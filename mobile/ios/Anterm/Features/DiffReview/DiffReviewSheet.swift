import SwiftUI

enum DiffReviewMode {
    case transcriptEntry(FfiTranscriptEntry)
    case repository(cwd: String)
}

/// Mobile-first single-column Git Diff reviewer supporting both inline Agent
/// Edit cards and full live repository diffs via `ControlStream`. Tap any diff
/// line to quote it straight into the Agent Composer.
struct DiffReviewSheet: View {
    let mode: DiffReviewMode
    var onCommentToAgent: ((String) -> Void)?

    @EnvironmentObject private var store: MobileWorkbenchStore
    @Environment(\.dismiss) private var dismiss
    @Environment(\.verticalSizeClass) private var verticalSizeClass

    @State private var repoDiff: FfiGitDiffSnapshot?
    @State private var selectedFile: String?
    @State private var isLoading: Bool = false
    @State private var loadError: String?

    private var isCompactHeight: Bool {
        verticalSizeClass == .compact
    }

    private var theme: MobileTheme {
        store.theme
    }

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                if let snap = repoDiff, !snap.files.isEmpty {
                    changedFilesBar(snap: snap)
                }

                ScrollView {
                    VStack(alignment: .leading, spacing: 8) {
                        if isLoading {
                            ProgressView("Loading Git diff...")
                                .frame(maxWidth: .infinity)
                                .padding(.top, 48)
                        } else if let err = loadError {
                            Text(err)
                                .font(.footnote)
                                .foregroundStyle(theme.warning)
                                .padding()
                        } else {
                            switch mode {
                            case .transcriptEntry(let entry):
                                if let path = entry.filePath {
                                    Text(path)
                                        .font(.system(.footnote, design: .monospaced).weight(.semibold))
                                        .foregroundStyle(theme.mutedForeground)
                                }
                                unifiedDiffLinesView(
                                    text: entry.body,
                                    defaultPath: entry.filePath ?? entry.title
                                )
                            case .repository:
                                if let snap = repoDiff {
                                    if snap.unifiedDiff.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                                        Text("Working tree clean (no uncommitted diff).")
                                            .font(.subheadline)
                                            .foregroundStyle(theme.mutedForeground)
                                            .frame(maxWidth: .infinity)
                                            .padding(.top, 48)
                                    } else {
                                        unifiedDiffLinesView(
                                            text: snap.unifiedDiff,
                                            defaultPath: selectedFile ?? snap.repoRoot
                                        )
                                    }
                                }
                            }
                        }
                    }
                    .padding(isCompactHeight ? 8 : 14)
                }
            }
            .foregroundStyle(theme.foreground)
            .background(theme.canvasBackground.ignoresSafeArea())
            .toolbarColorScheme(theme.colorScheme, for: .navigationBar)
            .navigationTitle(navigationTitle)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .task {
                await loadIfRepository(file: nil)
            }
        }
    }

    private var navigationTitle: String {
        if let branch = repoDiff?.branch, !branch.isEmpty {
            return "Diff · \(branch)"
        }
        return "Diff Review"
    }

    private func loadIfRepository(file: String?) async {
        guard case .repository(let cwd) = mode else { return }
        isLoading = true
        loadError = nil
        do {
            repoDiff = try await store.fetchGitDiff(cwd: cwd, filePath: file)
        } catch {
            loadError = error.localizedDescription
        }
        isLoading = false
    }

    private func changedFilesBar(snap: FfiGitDiffSnapshot) -> some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                fileChip(title: "All (\(snap.files.count))", active: selectedFile == nil) {
                    selectedFile = nil
                    Task { await loadIfRepository(file: nil) }
                }
                ForEach(snap.files, id: \.path) { file in
                    fileChip(
                        title: "\(file.status) \((file.path as NSString).lastPathComponent)",
                        active: selectedFile == file.path
                    ) {
                        selectedFile = file.path
                        Task { await loadIfRepository(file: file.path) }
                    }
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, isCompactHeight ? 5 : 8)
        }
        .background(theme.barBackground)
        .overlay(alignment: .bottom) {
            Rectangle().fill(theme.divider).frame(height: 0.5)
        }
    }

    private func fileChip(title: String, active: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title)
                .font(.system(.caption, design: .monospaced).weight(.medium))
                .padding(.horizontal, 10)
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

    private func unifiedDiffLinesView(text: String, defaultPath: String) -> some View {
        let lines = text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        return LazyVStack(alignment: .leading, spacing: 1) {
            ForEach(Array(lines.enumerated()), id: \.offset) { idx, line in
                let style = lineStyle(for: line)
                Button {
                    if let onCommentToAgent {
                        onCommentToAgent("Regarding `\(defaultPath)` (diff line \(idx + 1): `\(line.trimmingCharacters(in: .whitespaces))`): ")
                        dismiss()
                    }
                } label: {
                    Text(line.isEmpty ? " " : line)
                        .font(.system(size: 12, design: .monospaced))
                        .foregroundStyle(style.fg)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 2)
                        .background(style.bg)
                }
                .buttonStyle(.plain)
            }
        }
        .clipShape(RoundedRectangle(cornerRadius: 8))
    }

    private func lineStyle(for line: String) -> (fg: Color, bg: Color) {
        let tintOpacity = theme.isDark ? 0.14 : 0.10
        if line.hasPrefix("+++") || line.hasPrefix("---") || line.hasPrefix("diff ") {
            return (theme.mutedForeground, theme.subtleSurface)
        }
        if line.hasPrefix("@@") {
            return (theme.info, theme.info.opacity(tintOpacity))
        }
        if line.hasPrefix("+") {
            return (theme.success, theme.success.opacity(tintOpacity))
        }
        if line.hasPrefix("-") {
            return (theme.danger, theme.danger.opacity(tintOpacity))
        }
        return (theme.foreground.opacity(0.90), .clear)
    }
}
