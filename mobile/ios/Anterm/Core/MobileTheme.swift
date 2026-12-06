import Metal
import SwiftUI

/// Dynamic mobile theme mirrored live from the connected PC Anterm desktop.
/// Supports all built-in presets, custom user themes, light/dark modes, and
/// vertical/horizontal background gradients.
struct MobileTheme: Equatable {
    let id: String
    let name: String
    let isDark: Bool
    let fillKind: FfiThemeFillKind
    let backgroundRgb: UInt32
    let backgroundEndRgb: UInt32
    let foregroundRgb: UInt32
    let mutedForegroundRgb: UInt32
    let surfaceRgb: UInt32
    let elevatedSurfaceRgb: UInt32
    let subtleSurfaceRgb: UInt32
    let borderRgb: UInt32
    let dividerRgb: UInt32
    let accentRgb: UInt32
    let onAccentRgb: UInt32
    let selectionRgb: UInt32
    let caretRgb: UInt32
    let dangerRgb: UInt32
    let warningRgb: UInt32
    let successRgb: UInt32
    let infoRgb: UInt32
    let ansi16Rgb: [UInt32]

    /// Default fallback used before the mobile app has ever synced with a PC host.
    static let fallbackDark = MobileTheme(
        id: "github_dark",
        name: "GitHub Dark",
        isDark: true,
        fillKind: .solid,
        backgroundRgb: 0x0D1117,
        backgroundEndRgb: 0x0D1117,
        foregroundRgb: 0xE6EDF3,
        mutedForegroundRgb: 0x8B949E,
        surfaceRgb: 0x161B22,
        elevatedSurfaceRgb: 0x161B22,
        subtleSurfaceRgb: 0x21262D,
        borderRgb: 0x30363D,
        dividerRgb: 0x21262D,
        accentRgb: 0x58A6FF,
        onAccentRgb: 0x121418,
        selectionRgb: 0x21354D,
        caretRgb: 0x58A6FF,
        dangerRgb: 0xF85149,
        warningRgb: 0xD29922,
        successRgb: 0x3FB950,
        infoRgb: 0x58A6FF,
        ansi16Rgb: [
            0x484F58, 0xFF7B72, 0x3FB950, 0xD29922,
            0x58A6FF, 0xBC8CFF, 0x39C5CF, 0xB1BAC4,
            0x6E7681, 0xFFA198, 0x56D364, 0xE3B341,
            0x79C0FF, 0xD2A8FF, 0x56D4DD, 0xF0F6FC,
        ]
    )

    init(
        id: String,
        name: String,
        isDark: Bool,
        fillKind: FfiThemeFillKind,
        backgroundRgb: UInt32,
        backgroundEndRgb: UInt32,
        foregroundRgb: UInt32,
        mutedForegroundRgb: UInt32,
        surfaceRgb: UInt32,
        elevatedSurfaceRgb: UInt32,
        subtleSurfaceRgb: UInt32,
        borderRgb: UInt32,
        dividerRgb: UInt32,
        accentRgb: UInt32,
        onAccentRgb: UInt32,
        selectionRgb: UInt32,
        caretRgb: UInt32,
        dangerRgb: UInt32,
        warningRgb: UInt32,
        successRgb: UInt32,
        infoRgb: UInt32,
        ansi16Rgb: [UInt32]
    ) {
        self.id = id
        self.name = name
        self.isDark = isDark
        self.fillKind = fillKind
        self.backgroundRgb = backgroundRgb
        self.backgroundEndRgb = backgroundEndRgb
        self.foregroundRgb = foregroundRgb
        self.mutedForegroundRgb = mutedForegroundRgb
        self.surfaceRgb = surfaceRgb
        self.elevatedSurfaceRgb = elevatedSurfaceRgb
        self.subtleSurfaceRgb = subtleSurfaceRgb
        self.borderRgb = borderRgb
        self.dividerRgb = dividerRgb
        self.accentRgb = accentRgb
        self.onAccentRgb = onAccentRgb
        self.selectionRgb = selectionRgb
        self.caretRgb = caretRgb
        self.dangerRgb = dangerRgb
        self.warningRgb = warningRgb
        self.successRgb = successRgb
        self.infoRgb = infoRgb
        self.ansi16Rgb = ansi16Rgb
    }

    init(ffi: FfiHostTheme) {
        self.init(
            id: ffi.id,
            name: ffi.name,
            isDark: ffi.isDark,
            fillKind: ffi.fillKind,
            backgroundRgb: ffi.backgroundRgb,
            backgroundEndRgb: ffi.backgroundEndRgb,
            foregroundRgb: ffi.foregroundRgb,
            mutedForegroundRgb: ffi.mutedForegroundRgb,
            surfaceRgb: ffi.surfaceRgb,
            elevatedSurfaceRgb: ffi.elevatedSurfaceRgb,
            subtleSurfaceRgb: ffi.subtleSurfaceRgb,
            borderRgb: ffi.borderRgb,
            dividerRgb: ffi.dividerRgb,
            accentRgb: ffi.accentRgb,
            onAccentRgb: ffi.onAccentRgb,
            selectionRgb: ffi.selectionRgb,
            caretRgb: ffi.caretRgb,
            dangerRgb: ffi.dangerRgb,
            warningRgb: ffi.warningRgb,
            successRgb: ffi.successRgb,
            infoRgb: ffi.infoRgb,
            ansi16Rgb: ffi.ansi16Rgb
        )
    }

    var colorScheme: ColorScheme {
        isDark ? .dark : .light
    }

    var background: Color { Color(rgb24: backgroundRgb) }
    var backgroundEnd: Color { Color(rgb24: backgroundEndRgb) }
    var foreground: Color { Color(rgb24: foregroundRgb) }
    var mutedForeground: Color { Color(rgb24: mutedForegroundRgb) }

    /// Primary container card fill (lifted on dark themes, gently tinted on light themes).
    var cardBackground: Color { Color(rgb24: surfaceRgb) }

    /// Nested interactive row inside a card (elevated paper on light, stepped fill on dark).
    var nestedCardBackground: Color {
        isDark ? Color(rgb24: subtleSurfaceRgb) : Color(rgb24: elevatedSurfaceRgb)
    }

    var elevatedSurface: Color { Color(rgb24: elevatedSurfaceRgb) }
    var subtleSurface: Color { Color(rgb24: subtleSurfaceRgb) }

    /// Bottom composer / top toolbar strip surface.
    var barBackground: Color {
        isDark ? Color(rgb24: elevatedSurfaceRgb) : Color(rgb24: surfaceRgb)
    }

    /// Keyboard accessory bar surface.
    var accessoryBarBackground: Color {
        isDark ? Color(rgb24: backgroundRgb) : Color(rgb24: surfaceRgb)
    }

    var border: Color { Color(rgb24: borderRgb) }
    var divider: Color { Color(rgb24: dividerRgb) }
    var accent: Color { Color(rgb24: accentRgb) }
    var onAccent: Color { Color(rgb24: onAccentRgb) }
    var selection: Color { Color(rgb24: selectionRgb) }
    var caret: Color { Color(rgb24: caretRgb) }
    var danger: Color { Color(rgb24: dangerRgb) }
    var warning: Color { Color(rgb24: warningRgb) }
    var success: Color { Color(rgb24: successRgb) }
    var info: Color { Color(rgb24: infoRgb) }

    var shadowColor: Color {
        Color.black.opacity(isDark ? 0.35 : 0.12)
    }

    var defaultBgRgba: UInt32 {
        ((backgroundRgb & 0x00FF_FFFF) << 8) | 0xFF
    }

    var defaultFgRgba: UInt32 {
        ((foregroundRgb & 0x00FF_FFFF) << 8) | 0xFF
    }

    var caretRgba: UInt32 {
        ((caretRgb & 0x00FF_FFFF) << 8) | 0xFF
    }

    var metalClearColor: MTLClearColor {
        let r = Double((backgroundRgb >> 16) & 0xFF) / 255.0
        let g = Double((backgroundRgb >> 8) & 0xFF) / 255.0
        let b = Double(backgroundRgb & 0xFF) / 255.0
        return MTLClearColor(red: r, green: g, blue: b, alpha: 1.0)
    }

    var canvasBackground: MobileCanvasBackground {
        MobileCanvasBackground(theme: self)
    }
}

/// Renders solid or 2-stop gradient desktop theme canvases seamlessly on iOS.
struct MobileCanvasBackground: View {
    let theme: MobileTheme

    var body: some View {
        switch theme.fillKind {
        case .solid:
            theme.background
        case .verticalGradient:
            LinearGradient(
                colors: [theme.background, theme.backgroundEnd],
                startPoint: .top,
                endPoint: .bottom
            )
        case .horizontalGradient:
            LinearGradient(
                colors: [theme.background, theme.backgroundEnd],
                startPoint: .leading,
                endPoint: .trailing
            )
        }
    }
}

extension Color {
    init(rgb24: UInt32, opacity: Double = 1.0) {
        let r = Double((rgb24 >> 16) & 0xFF) / 255.0
        let g = Double((rgb24 >> 8) & 0xFF) / 255.0
        let b = Double(rgb24 & 0xFF) / 255.0
        self.init(red: r, green: g, blue: b, opacity: opacity)
    }
}
