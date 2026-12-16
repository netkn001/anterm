import CoreGraphics
import CoreText
import Metal
import MetalKit
import SwiftUI
import UIKit
import simd

/// Decoded header matching `anterm-client-core/src/frame.rs` (24 bytes, little-endian).
struct DecodedFrameHeader {
    let revision: UInt64
    let cols: UInt16
    let rows: UInt16
    let cursorCol: UInt16
    let cursorRow: UInt16
    let cursorShape: UInt8
    let flags: UInt8
    let dirtyRowCount: UInt16
}

struct DecodedPackedCell {
    let codepoint: UInt32
    let fgRgba: UInt32
    let bgRgba: UInt32
    let style: UInt16
}

private enum CellStyleFlag {
    static let bold: UInt16 = 1 << 0
    static let underline: UInt16 = 1 << 2
    static let dim: UInt16 = 1 << 4
    static let inverse: UInt16 = 1 << 5
    static let wideChar: UInt16 = 1 << 6
    static let wideCharSpacer: UInt16 = 1 << 7
}

private struct GlyphCacheKey: Hashable {
    let codepoint: UInt32
    let bold: Bool
    let wide: Bool
}

private struct MetalCellInstance {
    var origin: SIMD2<Float>
    var size: SIMD2<Float>
    var bgColor: SIMD4<Float>
    var fgColor: SIMD4<Float>
    var uvRect: SIMD4<Float>
    var flags: UInt32
    var _pad0: UInt32 = 0
    var _pad1: UInt32 = 0
    var _pad2: UInt32 = 0
}

private struct ViewportUniforms {
    var viewportSize: SIMD2<Float>
    var panOffset: SIMD2<Float>
    var zoomScale: Float
    var _pad0: Float = 0
    var _pad1: Float = 0
    var _pad2: Float = 0
}

/// MTKView subclass that keeps `drawableSize` strictly synchronized with
/// `bounds * contentScaleFactor` across portrait↔landscape rotations and keyboard
/// resizes without stretching the previous orientation's Metal framebuffer.
final class TerminalMTKView: MTKView {
    var onDrawableSizeChanged: ((CGSize) -> Void)?
    var onDetach: (() -> Void)?

    override func willMove(toWindow newWindow: UIWindow?) {
        super.willMove(toWindow: newWindow)
        if newWindow == nil {
            onDetach?()
        }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let scale = window?.screen.scale ?? UIScreen.main.scale
        if contentScaleFactor != scale {
            contentScaleFactor = scale
        }
        let targetW = max(1, (bounds.width * scale).rounded())
        let targetH = max(1, (bounds.height * scale).rounded())
        let targetSize = CGSize(width: targetW, height: targetH)
        if drawableSize != targetSize {
            drawableSize = targetSize
            onDrawableSizeChanged?(targetSize)
            setNeedsDisplay()
        }
    }
}

/// Native 120Hz Metal terminal renderer consuming Rust's packed 16-byte/cell frame buffer,
/// with HiDPI Retina CoreText glyph rasterization, proper CJK double-width cells,
/// strict aspect-ratio locking across portrait/landscape rotations, focal-point
/// pinch-to-zoom, and bounded pan/scrollback without altering PC PTY columns.
struct MetalTerminalView: UIViewRepresentable {
    let frameBytes: Data
    let theme: MobileTheme
    var bottomInsetPoints: CGFloat = 0
    var allowLeftEdgeBackSwipe: Bool = true
    var onTap: (() -> Void)?
    var onScroll: ((Int32) -> Void)?

    func makeCoordinator() -> MetalTerminalRenderer {
        MetalTerminalRenderer(
            theme: theme,
            bottomInsetPoints: bottomInsetPoints,
            allowLeftEdgeBackSwipe: allowLeftEdgeBackSwipe,
            onTap: onTap,
            onScroll: onScroll
        )
    }

    func makeUIView(context: Context) -> TerminalMTKView {
        let view = TerminalMTKView(frame: .zero, device: MTLCreateSystemDefaultDevice())
        view.enableSetNeedsDisplay = true
        view.isPaused = true
        view.autoResizeDrawable = false
        view.framebufferOnly = true
        view.preferredFramesPerSecond = 120
        view.contentScaleFactor = UIScreen.main.scale
        view.contentMode = .redraw
        view.isMultipleTouchEnabled = true
        view.layer.contentsGravity = .topLeft
        view.layer.needsDisplayOnBoundsChange = true
        view.clearColor = theme.metalClearColor
        view.delegate = context.coordinator
        view.onDrawableSizeChanged = { [weak coordinator = context.coordinator] size in
            coordinator?.handleDrawableSizeChanged(size)
        }
        view.onDetach = { [weak coordinator = context.coordinator] in
            coordinator?.stopMomentum()
        }

        let pinch = UIPinchGestureRecognizer(
            target: context.coordinator,
            action: #selector(MetalTerminalRenderer.handlePinch(_:))
        )
        pinch.delegate = context.coordinator

        let pan = UIPanGestureRecognizer(
            target: context.coordinator,
            action: #selector(MetalTerminalRenderer.handlePan(_:))
        )
        pan.minimumNumberOfTouches = 1
        pan.maximumNumberOfTouches = 1
        pan.cancelsTouchesInView = false
        pan.delegate = context.coordinator

        let doubleTap = UITapGestureRecognizer(
            target: context.coordinator,
            action: #selector(MetalTerminalRenderer.handleDoubleTap(_:))
        )
        doubleTap.numberOfTapsRequired = 2

        let singleTap = UITapGestureRecognizer(
            target: context.coordinator,
            action: #selector(MetalTerminalRenderer.handleSingleTap(_:))
        )
        singleTap.numberOfTapsRequired = 1
        singleTap.cancelsTouchesInView = false
        singleTap.require(toFail: doubleTap)

        view.addGestureRecognizer(pinch)
        view.addGestureRecognizer(pan)
        view.addGestureRecognizer(doubleTap)
        view.addGestureRecognizer(singleTap)

        context.coordinator.pinchRecognizer = pinch
        context.coordinator.panRecognizer = pan
        context.coordinator.attach(view: view)
        context.coordinator.applyTheme(theme, view: view)
        context.coordinator.applyBottomInset(bottomInsetPoints, view: view)
        context.coordinator.applyFrame(frameBytes, view: view)
        return view
    }

    func updateUIView(_ uiView: TerminalMTKView, context: Context) {
        context.coordinator.allowLeftEdgeBackSwipe = allowLeftEdgeBackSwipe
        context.coordinator.onTap = onTap
        context.coordinator.onScroll = onScroll
        context.coordinator.applyTheme(theme, view: uiView)
        context.coordinator.applyBottomInset(bottomInsetPoints, view: uiView)
        context.coordinator.applyFrame(frameBytes, view: uiView)
    }
}

private let terminalMetalShaderSource = """
#include <metal_stdlib>
using namespace metal;

struct CellInstance {
    float2 origin;
    float2 size;
    float4 bgColor;
    float4 fgColor;
    float4 uvRect;
    uint flags;
};

struct ViewportUniforms {
    float2 viewportSize;
    float2 panOffset;
    float zoomScale;
    float _pad0;
    float _pad1;
    float _pad2;
};

struct VertexOut {
    float4 position [[position]];
    float2 uv;
    float2 cellFrac;
    float4 bgColor;
    float4 fgColor;
    uint flags;
};

constant float2 kQuadVertices[6] = {
    float2(0.0, 0.0),
    float2(1.0, 0.0),
    float2(0.0, 1.0),
    float2(1.0, 0.0),
    float2(1.0, 1.0),
    float2(0.0, 1.0),
};

vertex VertexOut terminal_cell_vertex(
    uint vertexId [[vertex_id]],
    uint instanceId [[instance_id]],
    constant CellInstance *instances [[buffer(0)]],
    constant ViewportUniforms &uniforms [[buffer(1)]]
) {
    CellInstance cell = instances[instanceId];
    float2 corner = kQuadVertices[vertexId];
    float2 pixelPos = (cell.origin + corner * cell.size) * uniforms.zoomScale + uniforms.panOffset;

    float2 ndc = (pixelPos / max(uniforms.viewportSize, float2(1.0))) * 2.0 - 1.0;
    ndc.y = -ndc.y;

    VertexOut out;
    out.position = float4(ndc, 0.0, 1.0);
    out.uv = cell.uvRect.xy + corner * cell.uvRect.zw;
    out.cellFrac = corner;
    out.bgColor = cell.bgColor;
    out.fgColor = cell.fgColor;
    out.flags = cell.flags;
    return out;
}

fragment float4 terminal_cell_fragment(
    VertexOut in [[stage_in]],
    texture2d<float> glyphAtlas [[texture(0)]],
    sampler glyphSampler [[sampler(0)]]
) {
    float alpha = 0.0;
    if ((in.flags & 1u) != 0u) {
        alpha = glyphAtlas.sample(glyphSampler, in.uv).r;
    }
    // Underline rendering (flag bit 1)
    if ((in.flags & 2u) != 0u && in.cellFrac.y >= 0.90 && in.cellFrac.y <= 0.97) {
        alpha = max(alpha, 0.85);
    }
    return mix(in.bgColor, in.fgColor, alpha);
}
"""

private final class WeakDisplayLinkProxy: NSObject {
    weak var target: MetalTerminalRenderer?

    init(target: MetalTerminalRenderer) {
        self.target = target
    }

    @objc func tick(_ link: CADisplayLink) {
        target?.stepMomentum(link)
    }
}

final class MetalTerminalRenderer: NSObject, MTKViewDelegate, UIGestureRecognizerDelegate {
    var allowLeftEdgeBackSwipe: Bool
    var onTap: (() -> Void)?
    var onScroll: ((Int32) -> Void)?
    weak var pinchRecognizer: UIPinchGestureRecognizer?
    weak var panRecognizer: UIPanGestureRecognizer?

    private weak var hostView: MTKView?
    private var device: MTLDevice?
    private var commandQueue: MTLCommandQueue?
    private var pipelineState: MTLRenderPipelineState?
    private var samplerState: MTLSamplerState?
    private var atlasTexture: MTLTexture?

    private var cols: Int = 80
    private var rows: Int = 24
    private var cursorCol: Int = 0
    private var cursorRow: Int = 0
    private var cursorVisible: Bool = true
    private var grid: [[DecodedPackedCell]] = []
    private var defaultFgRgba: UInt32
    private var defaultBgRgba: UInt32
    private var caretRgba: UInt32
    private var appliedTheme: MobileTheme

    private var zoomScale: Float = 1.0
    private var panOffset: SIMD2<Float> = .zero
    private var followBottom: Bool = true
    private var lastDrawableSize: CGSize = .zero
    private var scrollAccumulator: CGFloat = 0
    private var bottomInsetPoints: CGFloat = 0
    private var lastPinchAnchor: SIMD2<Float>?
    private var momentumVelocityPx: SIMD2<Float> = .zero
    private var momentumDisplayLink: CADisplayLink?
    private var lastMomentumTimestamp: CFTimeInterval = 0

    // HiDPI Retina glyph atlas (2048x2048 r8Unorm = 4 MB VRAM):
    // 40x80 single-width and 80x80 double-width slots remain razor-sharp even at 3.5x zoom.
    private let atlasDim: Int = 2048
    private let cellPxW: Int = 40
    private let cellPxH: Int = 80
    private let slotPadding: Int = 2
    private var atlasCursorX: Int = 0
    private var atlasCursorY: Int = 0
    private var glyphMap: [GlyphCacheKey: SIMD4<Float>] = [:]

    private lazy var regularFont: CTFont = CTFontCreateWithName("Menlo-Regular" as CFString, 52, nil)
    private lazy var boldFont: CTFont = CTFontCreateWithName("Menlo-Bold" as CFString, 52, nil)

    init(
        theme: MobileTheme,
        bottomInsetPoints: CGFloat = 0,
        allowLeftEdgeBackSwipe: Bool = true,
        onTap: (() -> Void)? = nil,
        onScroll: ((Int32) -> Void)?
    ) {
        self.appliedTheme = theme
        self.defaultFgRgba = theme.defaultFgRgba
        self.defaultBgRgba = theme.defaultBgRgba
        self.caretRgba = theme.caretRgba
        self.bottomInsetPoints = bottomInsetPoints
        self.allowLeftEdgeBackSwipe = allowLeftEdgeBackSwipe
        self.onTap = onTap
        self.onScroll = onScroll
    }

    deinit {
        momentumDisplayLink?.invalidate()
    }

    func applyBottomInset(_ inset: CGFloat, view: MTKView) {
        let clamped = max(0, inset)
        guard abs(clamped - bottomInsetPoints) > 0.5 else { return }
        bottomInsetPoints = clamped
        let drawableW = Float(view.drawableSize.width)
        let drawableH = Float(view.drawableSize.height)
        if zoomScale <= 1.01 && followBottom {
            panOffset.x = 0
            panOffset.y = preferredBottomPanY(drawableW: drawableW, drawableH: drawableH)
        } else {
            clampPanOffset(drawableW: drawableW, drawableH: drawableH)
        }
        view.setNeedsDisplay()
    }

    private var currentScaleFactor: Float {
        Float(hostView?.contentScaleFactor ?? UIScreen.main.scale)
    }

    private func effectiveViewportHeight(drawableH: Float) -> Float {
        max(1, drawableH - Float(bottomInsetPoints) * max(currentScaleFactor, 1.0))
    }

    func applyTheme(_ theme: MobileTheme, view: MTKView) {
        let changed = theme != appliedTheme
        appliedTheme = theme
        defaultFgRgba = theme.defaultFgRgba
        defaultBgRgba = theme.defaultBgRgba
        caretRgba = theme.caretRgba
        view.clearColor = theme.metalClearColor
        if changed {
            view.setNeedsDisplay()
        }
    }

    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        guard gestureRecognizer === panRecognizer,
              let pan = panRecognizer,
              let view = hostView else {
            return true
        }
        // Yield single-finger left-edge rightward swipes to the portrait back-swipe
        // gesture whenever the terminal is already at its leading edge.
        if allowLeftEdgeBackSwipe, pan.numberOfTouches == 1, panOffset.x >= -1.0 {
            let start = pan.location(in: view)
            let velocity = pan.velocity(in: view)
            if start.x <= 32, velocity.x > abs(velocity.y) * 1.15, velocity.x > 0 {
                return false
            }
        }
        return true
    }

    func gestureRecognizer(
        _ gestureRecognizer: UIGestureRecognizer,
        shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
    ) -> Bool {
        false
    }

    func gestureRecognizer(
        _ gestureRecognizer: UIGestureRecognizer,
        shouldBeRequiredToFailBy otherGestureRecognizer: UIGestureRecognizer
    ) -> Bool {
        guard gestureRecognizer === panRecognizer else { return false }
        if otherGestureRecognizer is UIScreenEdgePanGestureRecognizer {
            return false
        }
        guard let otherView = otherGestureRecognizer.view,
              let hostView,
              otherView !== hostView,
              hostView.isDescendant(of: otherView) else {
            return false
        }
        // Prevent ancestor pan recognizers (including iOS 26's full-screen content pop)
        // from intercepting single-finger drags on the Metal terminal canvas.
        return true
    }

    func stopMomentum() {
        momentumDisplayLink?.invalidate()
        momentumDisplayLink = nil
        momentumVelocityPx = .zero
        lastMomentumTimestamp = 0
    }

    private func startMomentum(velocityPx: SIMD2<Float>) {
        stopMomentum()
        guard hypot(velocityPx.x, velocityPx.y) > 180 else { return }
        momentumVelocityPx = velocityPx
        lastMomentumTimestamp = 0
        let link = CADisplayLink(target: WeakDisplayLinkProxy(target: self), selector: #selector(WeakDisplayLinkProxy.tick(_:)))
        link.add(to: .main, forMode: .common)
        momentumDisplayLink = link
    }

    func stepMomentum(_ link: CADisplayLink) {
        guard let view = hostView else {
            stopMomentum()
            return
        }
        let now = link.timestamp
        if lastMomentumTimestamp == 0 {
            lastMomentumTimestamp = now
            return
        }
        let dt = Float(min(max(now - lastMomentumTimestamp, 1.0 / 240.0), 1.0 / 20.0))
        lastMomentumTimestamp = now

        let drawableW = Float(view.drawableSize.width)
        let drawableH = Float(view.drawableSize.height)
        guard drawableW > 0, drawableH > 0 else {
            stopMomentum()
            return
        }

        let prev = panOffset
        if zoomScale > 1.01 {
            panOffset.x += momentumVelocityPx.x * dt
            panOffset.y += momentumVelocityPx.y * dt
        } else {
            panOffset.y += momentumVelocityPx.y * dt
        }
        clampPanOffset(drawableW: drawableW, drawableH: drawableH)

        let movedX = abs(panOffset.x - prev.x) > 0.1
        let movedY = abs(panOffset.y - prev.y) > 0.1
        if !movedX { momentumVelocityPx.x = 0 }
        if !movedY { momentumVelocityPx.y = 0 }

        // Exponential friction tuned for natural 120Hz iOS deceleration.
        let decay = powf(0.92, dt * 60.0)
        momentumVelocityPx *= decay

        if zoomScale <= 1.01 {
            let bottomTarget = preferredBottomPanY(drawableW: drawableW, drawableH: drawableH)
            followBottom = panOffset.y <= bottomTarget + 4.0
        }

        view.setNeedsDisplay()

        if hypot(momentumVelocityPx.x, momentumVelocityPx.y) < 24 || (!movedX && !movedY) {
            stopMomentum()
        }
    }

    @objc func handleSingleTap(_ recognizer: UITapGestureRecognizer) {
        stopMomentum()
        onTap?()
    }

    @objc func handlePinch(_ recognizer: UIPinchGestureRecognizer) {
        guard let view = hostView else { return }
        let scaleFactor = Float(view.contentScaleFactor)
        let loc = recognizer.location(in: view)
        let anchor = SIMD2<Float>(Float(loc.x) * scaleFactor, Float(loc.y) * scaleFactor)

        switch recognizer.state {
        case .began:
            stopMomentum()
            lastPinchAnchor = anchor
            return
        case .ended, .cancelled, .failed:
            lastPinchAnchor = nil
            return
        default:
            break
        }

        let oldZoom = zoomScale
        let newZoom = min(max(oldZoom * Float(recognizer.scale), 1.0), 4.0)
        recognizer.scale = 1.0

        let anchorDelta = lastPinchAnchor.map { anchor - $0 } ?? .zero
        lastPinchAnchor = anchor

        let ratio = newZoom / oldZoom
        panOffset = anchor - (anchor - panOffset) * ratio + anchorDelta
        zoomScale = newZoom

        let drawableW = Float(view.drawableSize.width)
        let drawableH = Float(view.drawableSize.height)
        if zoomScale <= 1.01 {
            zoomScale = 1.0
            panOffset.x = 0
            followBottom = true
            panOffset.y = preferredBottomPanY(drawableW: drawableW, drawableH: drawableH)
        } else {
            followBottom = false
            clampPanOffset(drawableW: drawableW, drawableH: drawableH)
        }
        view.setNeedsDisplay()
    }

    @objc func handlePan(_ recognizer: UIPanGestureRecognizer) {
        guard let view = hostView else { return }
        let scaleFactor = Float(view.contentScaleFactor)
        let drawableW = Float(view.drawableSize.width)
        let drawableH = Float(view.drawableSize.height)
        let (_, cellH) = cellDimensions(drawableW: drawableW, drawableH: drawableH)
        let contentH = cellH * Float(rows) * zoomScale
        let effectiveH = effectiveViewportHeight(drawableH: drawableH)
        let minY = min(0, effectiveH - contentH)

        switch recognizer.state {
        case .began:
            stopMomentum()
            scrollAccumulator = 0
        case .ended:
            scrollAccumulator = 0
            if zoomScale > 1.01 || minY < -1.0 {
                let vel = recognizer.velocity(in: view)
                let vx = zoomScale > 1.01 ? Float(vel.x) * scaleFactor : 0
                let vy = Float(vel.y) * scaleFactor
                startMomentum(velocityPx: SIMD2<Float>(vx, vy))
            }
            return
        case .cancelled, .failed:
            scrollAccumulator = 0
            stopMomentum()
            return
        default:
            break
        }

        let translation = recognizer.translation(in: view)
        let lineStep: CGFloat = 14

        if zoomScale > 1.01 {
            followBottom = false
            panOffset.x += Float(translation.x) * scaleFactor
            let dyPx = Float(translation.y) * scaleFactor
            let proposedY = panOffset.y + dyPx
            var overflowPts: CGFloat = 0
            if proposedY > 0 {
                panOffset.y = 0
                if abs(translation.y) > abs(translation.x) {
                    overflowPts = CGFloat(proposedY / max(scaleFactor, 1.0))
                }
            } else if proposedY < minY {
                panOffset.y = minY
                if abs(translation.y) > abs(translation.x) {
                    overflowPts = CGFloat((proposedY - minY) / max(scaleFactor, 1.0))
                }
            } else {
                panOffset.y = proposedY
            }
            clampPanOffset(drawableW: drawableW, drawableH: drawableH)

            if overflowPts != 0 {
                scrollAccumulator += overflowPts
                let lines = Int32(scrollAccumulator / lineStep)
                if lines != 0 {
                    scrollAccumulator -= CGFloat(lines) * lineStep
                    onScroll?(lines)
                }
            }
            recognizer.setTranslation(.zero, in: view)
            view.setNeedsDisplay()
        } else if minY < -1.0 {
            // Content height exceeds viewport height (e.g. landscape or keyboard open):
            // pan smoothly over local rows with one finger and overflow into scrollback.
            let dyPx = Float(translation.y) * scaleFactor
            let proposedY = panOffset.y + dyPx
            var overflowPts: CGFloat = 0
            if proposedY > 0 {
                panOffset.y = 0
                overflowPts = CGFloat(proposedY / max(scaleFactor, 1.0))
            } else if proposedY < minY {
                panOffset.y = minY
                overflowPts = CGFloat((proposedY - minY) / max(scaleFactor, 1.0))
            } else {
                panOffset.y = proposedY
            }
            panOffset.x = 0
            let bottomTarget = preferredBottomPanY(drawableW: drawableW, drawableH: drawableH)
            followBottom = panOffset.y <= bottomTarget + 4.0

            if overflowPts != 0 {
                scrollAccumulator += overflowPts
                let lines = Int32(scrollAccumulator / lineStep)
                if lines != 0 {
                    scrollAccumulator -= CGFloat(lines) * lineStep
                    onScroll?(lines)
                }
            }
            recognizer.setTranslation(.zero, in: view)
            view.setNeedsDisplay()
        } else {
            scrollAccumulator += translation.y
            let lines = Int32(scrollAccumulator / lineStep)
            if lines != 0 {
                scrollAccumulator -= CGFloat(lines) * lineStep
                onScroll?(lines)
            }
            recognizer.setTranslation(.zero, in: view)
        }
    }

    @objc func handleDoubleTap(_ recognizer: UITapGestureRecognizer) {
        stopMomentum()
        zoomScale = 1.0
        followBottom = true
        panOffset.x = 0
        if let view = hostView {
            let drawableW = Float(view.drawableSize.width)
            let drawableH = Float(view.drawableSize.height)
            panOffset.y = preferredBottomPanY(drawableW: drawableW, drawableH: drawableH)
            view.setNeedsDisplay()
        } else {
            panOffset = .zero
        }
    }

    /// Always lock `cellH / cellW == cellPxH / cellPxW` (exact 1:2 glyph atlas ratio)
    /// so rotating portrait↔landscape or opening the keyboard never stretches or squashes text.
    /// When fitting full width overflows vertically in landscape (e.g. 80-col or split panes),
    /// scale down toward fitting viewport height while keeping a crisp readable floor.
    private func cellDimensions(drawableW: Float, drawableH: Float) -> (cellW: Float, cellH: Float) {
        let aspect = Float(cellPxH) / Float(cellPxW)
        let widthCellW = min(drawableW / Float(max(cols, 1)), Float(cellPxW))
        let widthCellH = widthCellW * aspect
        let effectiveH = effectiveViewportHeight(drawableH: drawableH)
        guard effectiveH > 1, rows > 0 else {
            return (widthCellW, widthCellH)
        }
        let contentH = widthCellH * Float(rows)
        let minReadableCellH = 13.0 * max(currentScaleFactor, 1.0)
        if contentH > effectiveH && widthCellH > minReadableCellH {
            let fitHeightCellH = effectiveH / Float(rows)
            let cellH = min(widthCellH, max(minReadableCellH, fitHeightCellH))
            let cellW = cellH / aspect
            return (cellW, cellH)
        }
        return (widthCellW, widthCellH)
    }

    /// Computes the vertical pan offset that keeps the cursor and latest non-blank row
    /// visible when the aspect-locked grid is taller than the current viewport (e.g. landscape).
    private func preferredBottomPanY(drawableW: Float, drawableH: Float) -> Float {
        guard drawableW > 0, drawableH > 0 else { return 0 }
        let (_, cellH) = cellDimensions(drawableW: drawableW, drawableH: drawableH)
        let contentH = cellH * Float(rows) * zoomScale
        let effectiveH = effectiveViewportHeight(drawableH: drawableH)
        let minY = min(0, effectiveH - contentH)
        guard minY < 0 else { return 0 }

        var lastActiveRow = min(max(cursorRow, 0), max(rows - 1, 0))
        let defaultBg: UInt32 = defaultBgRgba
        outer: for r in stride(from: min(rows, grid.count) - 1, through: 0, by: -1) {
            for cell in grid[r] {
                if cell.codepoint > 32 || cell.bgRgba != defaultBg {
                    lastActiveRow = max(lastActiveRow, r)
                    break outer
                }
            }
        }
        let targetBottomPx = Float(lastActiveRow + 1) * cellH * zoomScale + cellH * 0.5
        return max(minY, min(0, effectiveH - targetBottomPx))
    }

    private func clampPanOffset(drawableW: Float, drawableH: Float) {
        guard drawableW > 0, drawableH > 0 else { return }
        let (cellW, cellH) = cellDimensions(drawableW: drawableW, drawableH: drawableH)
        let contentW = cellW * Float(cols) * zoomScale
        let contentH = cellH * Float(rows) * zoomScale
        let effectiveH = effectiveViewportHeight(drawableH: drawableH)
        let minX = min(0, drawableW - contentW)
        let minY = min(0, effectiveH - contentH)
        panOffset.x = min(0, max(minX, panOffset.x))
        panOffset.y = min(0, max(minY, panOffset.y))
    }

    func handleDrawableSizeChanged(_ size: CGSize) {
        let drawableW = Float(size.width)
        let drawableH = Float(size.height)
        guard drawableW > 0, drawableH > 0 else { return }

        let prev = lastDrawableSize
        let orientationFlipped = prev.width > 0 && prev.height > 0
            && ((prev.width > prev.height) != (size.width > size.height))
        lastDrawableSize = size

        if orientationFlipped {
            stopMomentum()
            zoomScale = 1.0
            followBottom = true
            panOffset.x = 0
            panOffset.y = preferredBottomPanY(drawableW: drawableW, drawableH: drawableH)
        } else if zoomScale <= 1.01 && followBottom {
            panOffset.x = 0
            panOffset.y = preferredBottomPanY(drawableW: drawableW, drawableH: drawableH)
        } else {
            clampPanOffset(drawableW: drawableW, drawableH: drawableH)
        }
    }

    func attach(view: MTKView) {
        self.hostView = view
        guard let device = view.device else { return }
        self.device = device
        self.commandQueue = device.makeCommandQueue()

        if let library = (try? device.makeLibrary(source: terminalMetalShaderSource, options: nil))
            ?? device.makeDefaultLibrary(),
           let vert = library.makeFunction(name: "terminal_cell_vertex"),
           let frag = library.makeFunction(name: "terminal_cell_fragment") {
            let desc = MTLRenderPipelineDescriptor()
            desc.vertexFunction = vert
            desc.fragmentFunction = frag
            desc.colorAttachments[0].pixelFormat = view.colorPixelFormat
            self.pipelineState = try? device.makeRenderPipelineState(descriptor: desc)
        }

        let sampDesc = MTLSamplerDescriptor()
        sampDesc.minFilter = .linear
        sampDesc.magFilter = .linear
        sampDesc.mipFilter = .notMipmapped
        sampDesc.sAddressMode = .clampToEdge
        sampDesc.tAddressMode = .clampToEdge
        self.samplerState = device.makeSamplerState(descriptor: sampDesc)

        allocateAtlas(device: device)
    }

    private func allocateAtlas(device: MTLDevice) {
        let texDesc = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .r8Unorm,
            width: atlasDim,
            height: atlasDim,
            mipmapped: false
        )
        texDesc.usage = [.shaderRead]
        self.atlasTexture = device.makeTexture(descriptor: texDesc)
        self.atlasCursorX = 0
        self.atlasCursorY = 0
        self.glyphMap.removeAll(keepingCapacity: true)
    }

    func applyFrame(_ data: Data, view: MTKView) {
        guard data.count >= 24 else { return }
        data.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return }
            let newCols = Int(base.loadUnaligned(fromByteOffset: 8, as: UInt16.self))
            let newRows = Int(base.loadUnaligned(fromByteOffset: 10, as: UInt16.self))
            let cCol = Int(base.loadUnaligned(fromByteOffset: 12, as: UInt16.self))
            let cRow = Int(base.loadUnaligned(fromByteOffset: 14, as: UInt16.self))
            let flags = base.loadUnaligned(fromByteOffset: 17, as: UInt8.self)
            let dirtyRows = Int(base.loadUnaligned(fromByteOffset: 18, as: UInt16.self))

            guard newCols > 0, newRows > 0 else { return }
            if newCols != self.cols || newRows != self.rows || self.grid.count != newRows {
                self.cols = newCols
                self.rows = newRows
                let blank = DecodedPackedCell(
                    codepoint: 32,
                    fgRgba: self.defaultFgRgba,
                    bgRgba: self.defaultBgRgba,
                    style: 0
                )
                self.grid = Array(repeating: Array(repeating: blank, count: newCols), count: newRows)
            }
            self.cursorCol = cCol
            self.cursorRow = cRow
            self.cursorVisible = (flags & 0x02) != 0

            var offset = 24
            for _ in 0..<dirtyRows {
                guard offset + 4 <= data.count else { break }
                let rowIdx = Int(base.loadUnaligned(fromByteOffset: offset, as: UInt16.self))
                let cellCount = Int(base.loadUnaligned(fromByteOffset: offset + 2, as: UInt16.self))
                offset += 4
                let rowBytes = cellCount * 16
                guard offset + rowBytes <= data.count else { break }
                if rowIdx < self.rows {
                    let limit = min(cellCount, self.cols)
                    for col in 0..<limit {
                        let cOff = offset + col * 16
                        let cp = base.loadUnaligned(fromByteOffset: cOff, as: UInt32.self)
                        let fg = base.loadUnaligned(fromByteOffset: cOff + 4, as: UInt32.self)
                        let bg = base.loadUnaligned(fromByteOffset: cOff + 8, as: UInt32.self)
                        let style = base.loadUnaligned(fromByteOffset: cOff + 12, as: UInt16.self)
                        self.grid[rowIdx][col] = DecodedPackedCell(
                            codepoint: cp,
                            fgRgba: fg,
                            bgRgba: bg,
                            style: style
                        )
                    }
                }
                offset += rowBytes
            }
        }
        let drawableW = Float(view.drawableSize.width)
        let drawableH = Float(view.drawableSize.height)
        if zoomScale <= 1.01 && followBottom {
            panOffset.x = 0
            panOffset.y = preferredBottomPanY(drawableW: drawableW, drawableH: drawableH)
        } else {
            clampPanOffset(drawableW: drawableW, drawableH: drawableH)
        }
        view.setNeedsDisplay()
    }

    func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
        handleDrawableSizeChanged(size)
        view.setNeedsDisplay()
    }

    func draw(in view: MTKView) {
        guard let device,
              let queue = commandQueue,
              let pipeline = pipelineState,
              var atlas = atlasTexture,
              let sampler = samplerState,
              let passDesc = view.currentRenderPassDescriptor,
              let drawable = view.currentDrawable else {
            return
        }

        // Use the actual Metal drawable texture dimensions for THIS frame so NDC projection
        // can never mismatch the framebuffer during portrait↔landscape rotation transitions.
        let drawableW = Float(drawable.texture.width)
        let drawableH = Float(drawable.texture.height)
        guard drawableW > 0, drawableH > 0, cols > 0, rows > 0 else { return }

        if zoomScale <= 1.01 && followBottom {
            panOffset.x = 0
            panOffset.y = preferredBottomPanY(drawableW: drawableW, drawableH: drawableH)
        } else {
            clampPanOffset(drawableW: drawableW, drawableH: drawableH)
        }

        let (cellW, cellH) = cellDimensions(drawableW: drawableW, drawableH: drawableH)

        // Reset the atlas proactively if it is almost full so glyphs never disappear.
        if atlasCursorY + cellPxH + slotPadding >= atlasDim {
            allocateAtlas(device: device)
            if let fresh = atlasTexture {
                atlas = fresh
            }
        }

        var instances: [MetalCellInstance] = []
        instances.reserveCapacity(cols * rows)

        for r in 0..<min(rows, grid.count) {
            let row = grid[r]
            for c in 0..<min(cols, row.count) {
                let cell = row[c]
                // Trailing half of a double-width CJK glyph is already covered by its leading wide cell.
                if (cell.style & CellStyleFlag.wideCharSpacer) != 0 {
                    continue
                }

                let isWide = (cell.style & CellStyleFlag.wideChar) != 0 && (c + 1 < cols)
                let isBold = (cell.style & CellStyleFlag.bold) != 0
                let isDim = (cell.style & CellStyleFlag.dim) != 0
                let isUnderline = (cell.style & CellStyleFlag.underline) != 0

                var fg = unpackRgba(cell.fgRgba)
                var bg = unpackRgba(cell.bgRgba)
                if isDim {
                    // Blend toward the cell background so SGR 2 dim reads softly on both dark and light themes.
                    fg = bg + (fg - bg) * 0.65
                }
                if cursorVisible && r == cursorRow && (c == cursorCol || (isWide && c + 1 == cursorCol)) {
                    bg = unpackRgba(caretRgba)
                    fg = caretContrastInk(caret: caretRgba, bg: defaultBgRgba, fg: defaultFgRgba)
                }

                let uv: SIMD4<Float>
                var cellFlags: UInt32 = isUnderline ? 2 : 0
                if cell.codepoint > 32,
                   let rect = glyphUV(
                       codepoint: cell.codepoint,
                       bold: isBold,
                       wide: isWide,
                       texture: atlas
                   ) {
                    uv = rect
                    cellFlags |= 1
                } else {
                    uv = .zero
                }

                let quadW = isWide ? (cellW * 2.0) : cellW
                instances.append(
                    MetalCellInstance(
                        origin: SIMD2<Float>(Float(c) * cellW, Float(r) * cellH),
                        size: SIMD2<Float>(quadW, cellH),
                        bgColor: bg,
                        fgColor: fg,
                        uvRect: uv,
                        flags: cellFlags
                    )
                )
            }
        }

        guard !instances.isEmpty,
              let instanceBuf = device.makeBuffer(
                  bytes: instances,
                  length: MemoryLayout<MetalCellInstance>.stride * instances.count,
                  options: .storageModeShared
              ) else {
            return
        }

        var uniforms = ViewportUniforms(
            viewportSize: SIMD2<Float>(drawableW, drawableH),
            panOffset: panOffset,
            zoomScale: zoomScale
        )
        guard let cmdBuf = queue.makeCommandBuffer(),
              let encoder = cmdBuf.makeRenderCommandEncoder(descriptor: passDesc) else {
            return
        }

        encoder.setRenderPipelineState(pipeline)
        encoder.setVertexBuffer(instanceBuf, offset: 0, index: 0)
        encoder.setVertexBytes(&uniforms, length: MemoryLayout<ViewportUniforms>.stride, index: 1)
        encoder.setFragmentTexture(atlas, index: 0)
        encoder.setFragmentSamplerState(sampler, index: 0)
        encoder.drawPrimitives(
            type: .triangle,
            vertexStart: 0,
            vertexCount: 6,
            instanceCount: instances.count
        )
        encoder.endEncoding()
        cmdBuf.present(drawable)
        cmdBuf.commit()
    }

    private func glyphUV(
        codepoint: UInt32,
        bold: Bool,
        wide: Bool,
        texture: MTLTexture
    ) -> SIMD4<Float>? {
        let key = GlyphCacheKey(codepoint: codepoint, bold: bold, wide: wide)
        if let cached = glyphMap[key] {
            return cached
        }
        guard let scalar = UnicodeScalar(codepoint) else { return nil }

        let glyphW = wide ? (cellPxW * 2) : cellPxW
        let glyphH = cellPxH
        let stepW = glyphW + slotPadding
        let stepH = glyphH + slotPadding

        if atlasCursorX + stepW > atlasDim {
            atlasCursorX = 0
            atlasCursorY += stepH
        }
        guard atlasCursorY + stepH <= atlasDim else { return nil }

        let slotX = atlasCursorX
        let slotY = atlasCursorY
        atlasCursorX += stepW

        var bitmap = [UInt8](repeating: 0, count: glyphW * glyphH)
        bitmap.withUnsafeMutableBytes { ptr in
            guard let base = ptr.baseAddress,
                  let ctx = CGContext(
                      data: base,
                      width: glyphW,
                      height: glyphH,
                      bitsPerComponent: 8,
                      bytesPerRow: glyphW,
                      space: CGColorSpaceCreateDeviceGray(),
                      bitmapInfo: CGImageAlphaInfo.none.rawValue
                  ) else {
                return
            }
            ctx.setAllowsAntialiasing(true)
            ctx.setShouldAntialias(true)
            ctx.setAllowsFontSmoothing(true)
            ctx.setShouldSmoothFonts(true)
            ctx.setFillColor(gray: 0, alpha: 1)
            ctx.fill(CGRect(x: 0, y: 0, width: glyphW, height: glyphH))
            ctx.setFillColor(gray: 1, alpha: 1)

            // Crisp pixel-aligned lines for common box-drawing characters so TUI borders never fracture.
            if drawBoxDrawingIfMatched(codepoint: codepoint, width: glyphW, height: glyphH, ctx: ctx) {
                return
            }

            let baseFont = bold ? boldFont : regularFont
            let textStr = String(scalar) as CFString
            let attrs: [CFString: Any] = [
                kCTFontAttributeName: baseFont,
                kCTForegroundColorFromContextAttributeName: true
            ]
            guard let attrStr = CFAttributedStringCreate(nil, textStr, attrs as CFDictionary) else {
                return
            }
            let line = CTLineCreateWithAttributedString(attrStr)
            var ascent: CGFloat = 0
            var descent: CGFloat = 0
            var leading: CGFloat = 0
            let lineWidth = CGFloat(CTLineGetTypographicBounds(line, &ascent, &descent, &leading))
            let bounds = CTLineGetImageBounds(line, ctx)

            let availW = CGFloat(glyphW) - 4.0
            let availH = CGFloat(glyphH) - 4.0
            let measuredW = max(lineWidth, bounds.width)
            let measuredH = max(ascent + descent, bounds.height)

            // Gently scale down oversized fallback/CJK/symbol glyphs so nothing is ever clipped.
            let scaleX = measuredW > availW && measuredW > 0 ? (availW / measuredW) : 1.0
            let scaleY = measuredH > availH && measuredH > 0 ? (availH / measuredH) : 1.0
            let fitScale = min(1.0, min(scaleX, scaleY))

            let baseAscent = CTFontGetAscent(baseFont)
            let baseDescent = CTFontGetDescent(baseFont)
            let baselineY = (CGFloat(glyphH) - (baseAscent + baseDescent) * fitScale) * 0.5 + baseDescent * fitScale
            let originX = max(2.0, (CGFloat(glyphW) - lineWidth * fitScale) * 0.5)

            ctx.saveGState()
            ctx.translateBy(x: originX, y: baselineY)
            if fitScale < 0.999 {
                ctx.scaleBy(x: fitScale, y: fitScale)
            }
            ctx.textPosition = .zero
            CTLineDraw(line, ctx)
            ctx.restoreGState()
        }

        let region = MTLRegionMake2D(slotX, slotY, glyphW, glyphH)
        texture.replace(region: region, mipmapLevel: 0, withBytes: bitmap, bytesPerRow: glyphW)

        let inv = 1.0 / Float(atlasDim)
        let uv = SIMD4<Float>(
            Float(slotX) * inv,
            Float(slotY) * inv,
            Float(glyphW) * inv,
            Float(glyphH) * inv
        )
        glyphMap[key] = uv
        return uv
    }

    private func drawBoxDrawingIfMatched(
        codepoint: UInt32,
        width: Int,
        height: Int,
        ctx: CGContext
    ) -> Bool {
        let w = CGFloat(width)
        let h = CGFloat(height)
        let mx = w * 0.5
        let my = h * 0.5
        let t: CGFloat = 4.0

        switch codepoint {
        case 0x2500, 0x2501: // ─ ━
            ctx.fill(CGRect(x: 0, y: my - t * 0.5, width: w, height: t))
            return true
        case 0x2502, 0x2503: // │ ┃
            ctx.fill(CGRect(x: mx - t * 0.5, y: 0, width: t, height: h))
            return true
        case 0x250C, 0x256D: // ┌ ╭
            ctx.fill(CGRect(x: mx - t * 0.5, y: my - t * 0.5, width: w - mx + t * 0.5, height: t))
            ctx.fill(CGRect(x: mx - t * 0.5, y: 0, width: t, height: my + t * 0.5))
            return true
        case 0x2510, 0x256E: // ┐ ╮
            ctx.fill(CGRect(x: 0, y: my - t * 0.5, width: mx + t * 0.5, height: t))
            ctx.fill(CGRect(x: mx - t * 0.5, y: 0, width: t, height: my + t * 0.5))
            return true
        case 0x2514, 0x2570: // └ ╰
            ctx.fill(CGRect(x: mx - t * 0.5, y: my - t * 0.5, width: w - mx + t * 0.5, height: t))
            ctx.fill(CGRect(x: mx - t * 0.5, y: my - t * 0.5, width: t, height: h - my + t * 0.5))
            return true
        case 0x2518, 0x256F: // ┘ ╯
            ctx.fill(CGRect(x: 0, y: my - t * 0.5, width: mx + t * 0.5, height: t))
            ctx.fill(CGRect(x: mx - t * 0.5, y: my - t * 0.5, width: t, height: h - my + t * 0.5))
            return true
        case 0x251C, 0x2523: // ├ ┣
            ctx.fill(CGRect(x: mx - t * 0.5, y: 0, width: t, height: h))
            ctx.fill(CGRect(x: mx - t * 0.5, y: my - t * 0.5, width: w - mx + t * 0.5, height: t))
            return true
        case 0x2524, 0x252B: // ┤ ┫
            ctx.fill(CGRect(x: mx - t * 0.5, y: 0, width: t, height: h))
            ctx.fill(CGRect(x: 0, y: my - t * 0.5, width: mx + t * 0.5, height: t))
            return true
        case 0x252C, 0x2533: // ┬ ┳
            ctx.fill(CGRect(x: 0, y: my - t * 0.5, width: w, height: t))
            ctx.fill(CGRect(x: mx - t * 0.5, y: 0, width: t, height: my + t * 0.5))
            return true
        case 0x2534, 0x253B: // ┴ ┻
            ctx.fill(CGRect(x: 0, y: my - t * 0.5, width: w, height: t))
            ctx.fill(CGRect(x: mx - t * 0.5, y: my - t * 0.5, width: t, height: h - my + t * 0.5))
            return true
        case 0x253C, 0x254B: // ┼ ╋
            ctx.fill(CGRect(x: 0, y: my - t * 0.5, width: w, height: t))
            ctx.fill(CGRect(x: mx - t * 0.5, y: 0, width: t, height: h))
            return true
        default:
            return false
        }
    }

    private func unpackRgba(_ packed: UInt32) -> SIMD4<Float> {
        let r = Float((packed >> 24) & 0xFF) / 255.0
        let g = Float((packed >> 16) & 0xFF) / 255.0
        let b = Float((packed >> 8) & 0xFF) / 255.0
        let a = Float(packed & 0xFF) / 255.0
        return SIMD4<Float>(r, g, b, a)
    }

    private func caretContrastInk(caret: UInt32, bg: UInt32, fg: UInt32) -> SIMD4<Float> {
        let lCaret = relativeLuminance(caret)
        let lBg = relativeLuminance(bg)
        let lFg = relativeLuminance(fg)
        let cBg = (max(lCaret, lBg) + 0.05) / (min(lCaret, lBg) + 0.05)
        let cFg = (max(lCaret, lFg) + 0.05) / (min(lCaret, lFg) + 0.05)
        return unpackRgba(cBg >= cFg ? bg : fg)
    }

    private func relativeLuminance(_ packed: UInt32) -> Float {
        func lin(_ c: UInt32) -> Float {
            let s = Float(c & 0xFF) / 255.0
            return s <= 0.03928 ? (s / 12.92) : pow((s + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * lin(packed >> 24) + 0.7152 * lin(packed >> 16) + 0.0722 * lin(packed >> 8)
    }
}
