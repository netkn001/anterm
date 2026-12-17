import SwiftUI
import UIKit

private enum FilePreviewMode: Equatable {
    case markdown
    case reflow
    case raw
}

/// Remote host file tree browser and read-only code/document viewer powered by `ControlStream`,
/// with mobile-first Reflow line wrapping, Raw horizontal view, Markdown preview,
/// and 1-tap `@file` mention insertion into the active Agent Composer.
struct FileBrowserSheet: View {
    let rootPath: String
    let onMentionPath: (String) -> Void

    @EnvironmentObject private var store: MobileWorkbenchStore
    @Environment(\.dismiss) private var dismiss
    @Environment(\.verticalSizeClass) private var verticalSizeClass

    @State private var currentPath: String = ""
    @State private var entries: [FfiFileEntry] = []
    @State private var previewFile: FfiFileEntry?
    @State private var previewText: String = ""
    @State private var previewLines: [String] = []
    @State private var maxLineCharCount: Int = 0
    @State private var previewMode: FilePreviewMode = .reflow
    @State private var showLineNumbers: Bool = true
    @State private var copiedFile: Bool = false
    @State private var isLoading: Bool = false
    @State private var errorText: String?

    private var isCompactHeight: Bool {
        verticalSizeClass == .compact
    }

    private var theme: MobileTheme {
        store.theme
    }

    private var codeFontSize: CGFloat {
        isCompactHeight ? 12 : 13
    }

    private var isMarkdownFile: Bool {
        guard let file = previewFile else { return false }
        let ext = (file.name as NSString).pathExtension.lowercased()
        return ext == "md" || ext == "markdown" || ext == "mdown" || ext == "mkd" || ext == "mdx"
    }

    private var lineNumberColumnWidth: CGFloat {
        let digits = max(2, String(max(1, previewLines.count)).count)
        return CGFloat(digits) * 7.8 + 8
    }

    var body: some View {
        NavigationStack {
            Group {
                if previewFile != nil {
                    filePreviewView
                } else {
                    directoryListView
                }
            }
            .foregroundStyle(theme.foreground)
            .background(theme.canvasBackground.ignoresSafeArea())
            .toolbarColorScheme(theme.colorScheme, for: .navigationBar)
            .navigationTitle(
                previewFile?.name ?? ((currentPath as NSString).lastPathComponent.isEmpty ? rootPath : (currentPath as NSString).lastPathComponent)
            )
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    if previewFile != nil {
                        Button("Back") {
                            previewFile = nil
                            copiedFile = false
                        }
                    } else if currentPath != rootPath {
                        Button("Up") {
                            let parent = (currentPath as NSString).deletingLastPathComponent
                            if !parent.isEmpty {
                                Task { await loadDir(parent) }
                            }
                        }
                    } else {
                        Button("Close") { dismiss() }
                    }
                }
                ToolbarItem(placement: .confirmationAction) {
                    if let file = previewFile {
                        Button("@Mention") {
                            onMentionPath(file.path)
                            dismiss()
                        }
                    } else {
                        Button("Done") { dismiss() }
                    }
                }
            }
            .task {
                await loadDir(rootPath)
            }
        }
    }

    private var directoryListView: some View {
        List {
            if let errorText {
                Text(errorText)
                    .font(.footnote)
                    .foregroundStyle(theme.warning)
                    .listRowBackground(theme.cardBackground)
            }
            if isLoading {
                ProgressView()
                    .listRowBackground(theme.cardBackground)
            } else {
                ForEach(entries, id: \.path) { entry in
                    Button {
                        if entry.isDir {
                            Task { await loadDir(entry.path) }
                        } else {
                            Task { await openFile(entry) }
                        }
                    } label: {
                        HStack(spacing: 10) {
                            Image(systemName: entry.isDir ? "folder.fill" : "doc.text")
                                .foregroundStyle(entry.isDir ? theme.accent : theme.mutedForeground)
                            Text(entry.name)
                                .font(.system(.subheadline, design: .monospaced))
                                .foregroundStyle(entry.ignored ? theme.mutedForeground : theme.foreground)
                            Spacer()
                            if !entry.isDir {
                                Button("@") {
                                    onMentionPath(entry.path)
                                    dismiss()
                                }
                                .font(.caption.weight(.bold))
                                .buttonStyle(.bordered)
                                .controlSize(.mini)
                            }
                        }
                    }
                    .buttonStyle(.plain)
                    .listRowBackground(theme.cardBackground)
                    .listRowSeparatorTint(theme.divider)
                }
            }
        }
        .scrollContentBackground(.hidden)
    }

    private var filePreviewView: some View {
        VStack(spacing: 0) {
            previewModeBar

            if previewText.isEmpty {
                VStack(spacing: 8) {
                    Image(systemName: "doc")
                        .font(.title2)
                        .foregroundStyle(theme.mutedForeground)
                    Text("Empty file")
                        .font(.subheadline)
                        .foregroundStyle(theme.mutedForeground)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                switch previewMode {
                case .markdown:
                    markdownPreviewContent
                case .reflow:
                    reflowCodePreviewContent
                case .raw:
                    rawCodePreviewContent
                }
            }
        }
    }

    private var previewModeBar: some View {
        HStack(spacing: 8) {
            HStack(spacing: 6) {
                if isMarkdownFile {
                    modePill(title: "Preview", mode: .markdown)
                }
                modePill(title: "Reflow", mode: .reflow)
                modePill(title: "Raw", mode: .raw)
            }

            Spacer(minLength: 6)

            if previewMode != .markdown && !previewLines.isEmpty {
                Button {
                    withAnimation(.easeInOut(duration: 0.15)) {
                        showLineNumbers.toggle()
                    }
                } label: {
                    Image(systemName: "list.number")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(showLineNumbers ? theme.accent : theme.mutedForeground)
                        .frame(width: 28, height: 26)
                        .background(
                            showLineNumbers
                                ? theme.accent.opacity(theme.isDark ? 0.18 : 0.12)
                                : theme.subtleSurface.opacity(0.8),
                            in: RoundedRectangle(cornerRadius: 7, style: .continuous)
                        )
                }
                .buttonStyle(.plain)
                .accessibilityLabel(showLineNumbers ? "Hide Line Numbers" : "Show Line Numbers")
            }

            if !previewText.isEmpty {
                Button {
                    UIPasteboard.general.string = previewText
                    copiedFile = true
                    Task {
                        try? await Task.sleep(nanoseconds: 1_400_000_000)
                        copiedFile = false
                    }
                } label: {
                    HStack(spacing: 4) {
                        Image(systemName: copiedFile ? "checkmark" : "doc.on.doc")
                            .font(.system(size: 11.5, weight: .semibold))
                        Text(copiedFile ? "Copied" : "Copy")
                            .font(.caption.weight(.medium))
                    }
                    .foregroundStyle(copiedFile ? theme.success : theme.mutedForeground)
                    .padding(.horizontal, 9)
                    .padding(.vertical, 5)
                    .background(theme.subtleSurface.opacity(0.85), in: Capsule())
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, isCompactHeight ? 5 : 8)
        .background(theme.barBackground)
        .overlay(alignment: .bottom) {
            Rectangle().fill(theme.divider).frame(height: 0.5)
        }
    }

    private func modePill(title: String, mode: FilePreviewMode) -> some View {
        let active = previewMode == mode
        return Button {
            withAnimation(.easeInOut(duration: 0.15)) {
                previewMode = mode
            }
        } label: {
            Text(title)
                .font(.caption.weight(active ? .semibold : .medium))
                .padding(.horizontal, 11)
                .padding(.vertical, 5)
                .background(active ? theme.accent : theme.subtleSurface, in: Capsule())
                .foregroundStyle(active ? theme.onAccent : theme.foreground)
                .overlay(
                    Capsule()
                        .stroke(active ? Color.clear : theme.border.opacity(0.45), lineWidth: 1)
                )
        }
        .buttonStyle(.plain)
    }

    private var markdownPreviewContent: some View {
        ScrollView(.vertical) {
            MarkdownContentView(markdown: previewText, theme: theme)
                .padding(.horizontal, isCompactHeight ? 12 : 16)
                .padding(.vertical, isCompactHeight ? 10 : 14)
        }
    }

    private var reflowCodePreviewContent: some View {
        ScrollView(.vertical) {
            LazyVStack(alignment: .leading, spacing: isCompactHeight ? 1.5 : 2.5) {
                ForEach(Array(previewLines.enumerated()), id: \.offset) { idx, line in
                    HStack(alignment: .firstTextBaseline, spacing: 12) {
                        if showLineNumbers {
                            Text("\(idx + 1)")
                                .font(.system(size: max(codeFontSize - 1.5, 10), design: .monospaced).monospacedDigit())
                                .foregroundStyle(theme.mutedForeground.opacity(0.55))
                                .frame(width: lineNumberColumnWidth, alignment: .trailing)
                        }

                        Text(line.isEmpty ? " " : line)
                            .font(.system(size: codeFontSize, design: .monospaced))
                            .foregroundStyle(theme.foreground)
                            .lineSpacing(isCompactHeight ? 1.5 : 2.5)
                            .multilineTextAlignment(.leading)
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .textSelection(.enabled)
                    }
                }
            }
            .overlay(alignment: .leading) {
                if showLineNumbers {
                    Rectangle()
                        .fill(theme.divider.opacity(0.55))
                        .frame(width: 0.5)
                        .offset(x: lineNumberColumnWidth + 6)
                }
            }
            .padding(.horizontal, isCompactHeight ? 10 : 12)
            .padding(.vertical, isCompactHeight ? 8 : 12)
        }
    }

    private var rawCodePreviewContent: some View {
        let estimatedCharWidth: CGFloat = codeFontSize * 0.64
        let gutterWidth: CGFloat = showLineNumbers ? (lineNumberColumnWidth + 14) : 0
        let estimatedContentWidth = CGFloat(maxLineCharCount) * estimatedCharWidth + gutterWidth + 28

        return GeometryReader { geo in
            ScrollView([.vertical, .horizontal]) {
                LazyVStack(alignment: .leading, spacing: isCompactHeight ? 1.5 : 2.5) {
                    ForEach(Array(previewLines.enumerated()), id: \.offset) { idx, line in
                        HStack(alignment: .firstTextBaseline, spacing: 12) {
                            if showLineNumbers {
                                Text("\(idx + 1)")
                                    .font(.system(size: max(codeFontSize - 1.5, 10), design: .monospaced).monospacedDigit())
                                    .foregroundStyle(theme.mutedForeground.opacity(0.55))
                                    .frame(width: lineNumberColumnWidth, alignment: .trailing)
                            }

                            Text(line.isEmpty ? " " : line)
                                .font(.system(size: codeFontSize, design: .monospaced))
                                .foregroundStyle(theme.foreground)
                                .fixedSize(horizontal: true, vertical: false)
                                .textSelection(.enabled)
                        }
                    }
                }
                .overlay(alignment: .leading) {
                    if showLineNumbers {
                        Rectangle()
                            .fill(theme.divider.opacity(0.55))
                            .frame(width: 0.5)
                            .offset(x: lineNumberColumnWidth + 6)
                    }
                }
                .padding(.horizontal, isCompactHeight ? 10 : 12)
                .padding(.vertical, isCompactHeight ? 8 : 12)
                .frame(minWidth: max(geo.size.width, estimatedContentWidth), alignment: .leading)
            }
        }
    }

    private func loadDir(_ path: String) async {
        isLoading = true
        errorText = nil
        currentPath = path
        do {
            entries = try await store.listDirectory(path: path)
        } catch {
            errorText = error.localizedDescription
        }
        isLoading = false
    }

    private func openFile(_ entry: FfiFileEntry) async {
        isLoading = true
        errorText = nil
        copiedFile = false
        do {
            let text = try await store.readFileText(path: entry.path)
            let normalized = text
                .replacingOccurrences(of: "\r\n", with: "\n")
                .replacingOccurrences(of: "\r", with: "\n")
            let rawLines = normalized
                .split(separator: "\n", omittingEmptySubsequences: false)
                .map { String($0).replacingOccurrences(of: "\t", with: "    ") }

            previewText = text
            previewLines = text.isEmpty ? [] : rawLines
            maxLineCharCount = previewLines.reduce(0) { max($0, $1.count) }
            previewFile = entry

            let ext = (entry.name as NSString).pathExtension.lowercased()
            let isMd = ext == "md" || ext == "markdown" || ext == "mdown" || ext == "mkd" || ext == "mdx"
            previewMode = isMd ? .markdown : .reflow
        } catch {
            errorText = error.localizedDescription
        }
        isLoading = false
    }
}
