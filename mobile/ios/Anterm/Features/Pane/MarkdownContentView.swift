import SwiftUI
import UIKit

/// Native SwiftUI block + inline Markdown renderer tailored for coding-agent
/// transcripts (`agy`, Claude Code, Codex) on mobile:
/// - Headings (`#`..`######`) with semantic hierarchy
/// - Fenced code blocks (` ``` ` / `~~~`) with language label, horizontal scroll, and 1-tap copy
/// - Ordered, unordered, nested, and task (`[x]` / `[ ]`) lists
/// - Blockquotes (including GitHub-style alerts)
/// - GFM pipe tables
/// - Horizontal rules
/// - Inline bold, italic, strikethrough, styled `inline code`, clickable web links,
///   and clean file-reference pills for desktop `file://` links.
struct MarkdownContentView: View {
    let markdown: String
    let theme: MobileTheme

    private var blocks: [MarkdownBlock] {
        MarkdownBlockParser.parse(markdown)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { index, block in
                blockView(block, isFirst: index == 0)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func blockView(_ block: MarkdownBlock, isFirst: Bool) -> some View {
        switch block {
        case .heading(let level, let text):
            let hFont = headingFont(for: level)
            VStack(alignment: .leading, spacing: 4) {
                Text(styledInlineMarkdown(text, codeFont: hFont.monospaced(), theme: theme))
                    .font(hFont)
                    .foregroundStyle(theme.foreground)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
                if level == 1 {
                    Rectangle()
                        .fill(theme.divider.opacity(0.75))
                        .frame(height: 0.5)
                }
            }
            .padding(.top, isFirst ? 0 : (level <= 2 ? 6 : 4))

        case .paragraph(let text):
            Text(styledInlineMarkdown(text, codeFont: .system(.footnote, design: .monospaced), theme: theme))
                .font(.subheadline)
                .foregroundStyle(theme.foreground)
                .lineSpacing(2)
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)

        case .codeBlock(let language, let code):
            MarkdownCodeBlockView(language: language, code: code, theme: theme)

        case .list(let items):
            VStack(alignment: .leading, spacing: 5) {
                ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                    HStack(alignment: .firstTextBaseline, spacing: 6) {
                        listMarkerView(for: item)
                        Text(styledInlineMarkdown(item.text, codeFont: .system(.footnote, design: .monospaced), theme: theme))
                            .font(.subheadline)
                            .foregroundStyle(theme.foreground)
                            .lineSpacing(2)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                    }
                    .padding(.leading, CGFloat(min(item.indentLevel, 4)) * 14)
                }
            }

        case .blockquote(let text):
            HStack(alignment: .top, spacing: 10) {
                RoundedRectangle(cornerRadius: 1.5)
                    .fill(theme.accent.opacity(0.65))
                    .frame(width: 3)
                MarkdownContentView(markdown: text, theme: theme)
                    .opacity(0.92)
            }
            .padding(.vertical, 4)
            .padding(.horizontal, 10)
            .background(
                theme.subtleSurface.opacity(theme.isDark ? 0.45 : 0.55),
                in: RoundedRectangle(cornerRadius: 8)
            )

        case .table(let headers, let rows):
            MarkdownTableView(headers: headers, rows: rows, theme: theme)

        case .thematicBreak:
            Rectangle()
                .fill(theme.divider.opacity(0.85))
                .frame(height: 0.5)
                .padding(.vertical, 4)
        }
    }

    private func headingFont(for level: Int) -> Font {
        switch level {
        case 1: .title3.weight(.bold)
        case 2: .headline.weight(.bold)
        case 3: .subheadline.weight(.bold)
        default: .subheadline.weight(.semibold)
        }
    }

    @ViewBuilder
    private func listMarkerView(for item: MarkdownListItem) -> some View {
        switch item.marker {
        case .bullet:
            Text(item.indentLevel == 0 ? "•" : (item.indentLevel == 1 ? "◦" : "▪"))
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(theme.mutedForeground)
                .frame(width: 12, alignment: .center)
        case .ordered(let number):
            Text("\(number).")
                .font(.subheadline.weight(.semibold).monospacedDigit())
                .foregroundStyle(theme.mutedForeground)
                .frame(minWidth: 18, alignment: .trailing)
        case .task(let checked):
            Image(systemName: checked ? "checkmark.square.fill" : "square")
                .font(.footnote)
                .foregroundStyle(checked ? theme.success : theme.mutedForeground)
                .frame(width: 15, alignment: .center)
        }
    }
}

// MARK: - Code Block & Table Subviews

private struct MarkdownCodeBlockView: View {
    let language: String?
    let code: String
    let theme: MobileTheme

    @State private var copied: Bool = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(language?.isEmpty == false ? language! : "code")
                    .font(.system(.caption2, design: .monospaced).weight(.medium))
                    .foregroundStyle(theme.mutedForeground)
                Spacer()
                Button {
                    UIPasteboard.general.string = code
                    copied = true
                    Task {
                        try? await Task.sleep(nanoseconds: 1_400_000_000)
                        copied = false
                    }
                } label: {
                    Label(copied ? "Copied" : "Copy", systemImage: copied ? "checkmark" : "doc.on.doc")
                        .font(.caption2.weight(.medium))
                        .foregroundStyle(copied ? theme.success : theme.mutedForeground)
                }
                .buttonStyle(.plain)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(theme.subtleSurface.opacity(theme.isDark ? 0.55 : 0.7))

            Rectangle()
                .fill(theme.divider.opacity(0.65))
                .frame(height: 0.5)

            ScrollView(.horizontal, showsIndicators: false) {
                Text(code)
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(theme.foreground)
                    .textSelection(.enabled)
                    .padding(10)
            }
        }
        .background(theme.nestedCardBackground, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        .clipShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 9, style: .continuous)
                .stroke(theme.border.opacity(0.45), lineWidth: 1)
        )
    }
}

private struct MarkdownTableView: View {
    let headers: [String]
    let rows: [[String]]
    let theme: MobileTheme

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            Grid(alignment: .leading, horizontalSpacing: 0, verticalSpacing: 0) {
                GridRow {
                    ForEach(Array(headers.enumerated()), id: \.offset) { col, header in
                        Text(styledInlineMarkdown(header, codeFont: .system(.caption, design: .monospaced).weight(.semibold), theme: theme))
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(theme.foreground)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 7)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(theme.subtleSurface.opacity(theme.isDark ? 0.6 : 0.75))
                            .overlay(alignment: .trailing) {
                                if col < headers.count - 1 {
                                    Rectangle().fill(theme.divider.opacity(0.6)).frame(width: 0.5)
                                }
                            }
                    }
                }

                Rectangle()
                    .fill(theme.divider.opacity(0.8))
                    .frame(height: 0.5)
                    .gridCellUnsizedAxes(.horizontal)

                ForEach(Array(rows.enumerated()), id: \.offset) { rowIdx, row in
                    GridRow {
                        ForEach(0..<headers.count, id: \.self) { col in
                            let cell = col < row.count ? row[col] : ""
                            Text(styledInlineMarkdown(cell, codeFont: .system(.caption, design: .monospaced), theme: theme))
                                .font(.caption)
                                .foregroundStyle(theme.foreground)
                                .padding(.horizontal, 10)
                                .padding(.vertical, 6)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .background(
                                    rowIdx.isMultiple(of: 2)
                                        ? theme.nestedCardBackground
                                        : theme.cardBackground
                                )
                                .overlay(alignment: .trailing) {
                                    if col < headers.count - 1 {
                                        Rectangle().fill(theme.divider.opacity(0.5)).frame(width: 0.5)
                                    }
                                }
                        }
                    }
                    if rowIdx < rows.count - 1 {
                        Rectangle()
                            .fill(theme.divider.opacity(0.5))
                            .frame(height: 0.5)
                            .gridCellUnsizedAxes(.horizontal)
                    }
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .stroke(theme.border.opacity(0.45), lineWidth: 1)
            )
        }
    }
}

// MARK: - Inline Markdown Styling

private func styledInlineMarkdown(
    _ text: String,
    codeFont: Font,
    theme: MobileTheme
) -> AttributedString {
    guard var attributed = try? AttributedString(
        markdown: text,
        options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)
    ) else {
        return AttributedString(text)
    }

    var codeRanges: [Range<AttributedString.Index>] = []
    var localFileLinkRanges: [Range<AttributedString.Index>] = []
    var webLinkRanges: [Range<AttributedString.Index>] = []

    for run in attributed.runs {
        if run.inlinePresentationIntent?.contains(.code) == true {
            codeRanges.append(run.range)
        }
        if let link = run.link {
            if link.scheme?.lowercased() == "file" {
                localFileLinkRanges.append(run.range)
            } else {
                webLinkRanges.append(run.range)
            }
        }
    }

    for range in codeRanges {
        attributed[range].font = codeFont
        attributed[range].backgroundColor = theme.subtleSurface
    }
    for range in localFileLinkRanges {
        // Desktop `file://` links are not openable on iOS; render them as clean accented file tokens.
        attributed[range].link = nil
        attributed[range].font = codeFont
        attributed[range].foregroundColor = theme.accent
        attributed[range].backgroundColor = theme.accent.opacity(theme.isDark ? 0.14 : 0.10)
    }
    for range in webLinkRanges {
        attributed[range].foregroundColor = theme.accent
    }
    return attributed
}

// MARK: - Block Markdown Parser

private enum MarkdownBlock {
    case heading(level: Int, text: String)
    case paragraph(String)
    case codeBlock(language: String?, code: String)
    case list([MarkdownListItem])
    case blockquote(String)
    case table(headers: [String], rows: [[String]])
    case thematicBreak
}

private enum MarkdownListMarker {
    case bullet
    case ordered(Int)
    case task(checked: Bool)
}

private struct MarkdownListItem {
    let indentLevel: Int
    let marker: MarkdownListMarker
    var text: String
}

private enum MarkdownBlockParser {
    static func parse(_ markdown: String) -> [MarkdownBlock] {
        let normalized = markdown
            .replacingOccurrences(of: "\r\n", with: "\n")
            .replacingOccurrences(of: "\r", with: "\n")
        let lines = normalized.components(separatedBy: "\n")
        var blocks: [MarkdownBlock] = []
        var i = 0

        while i < lines.count {
            let line = lines[i]
            let trimmed = line.trimmingCharacters(in: .whitespaces)

            if trimmed.isEmpty {
                i += 1
                continue
            }

            // 1. Fenced code block (``` or ~~~)
            if let fence = parseFenceOpen(line) {
                i += 1
                var codeLines: [String] = []
                while i < lines.count {
                    if isFenceClose(lines[i], fenceChar: fence.char, minCount: fence.count) {
                        i += 1
                        break
                    }
                    codeLines.append(lines[i])
                    i += 1
                }
                blocks.append(.codeBlock(language: fence.language, code: codeLines.joined(separator: "\n")))
                continue
            }

            // 2. ATX Heading (# .. ######)
            if let heading = parseHeading(line) {
                blocks.append(.heading(level: heading.level, text: heading.text))
                i += 1
                continue
            }

            // 3. Thematic break (---, ***, ___)
            if isThematicBreak(trimmed) {
                blocks.append(.thematicBreak)
                i += 1
                continue
            }

            // 4. Blockquote (> ...)
            if trimmed.hasPrefix(">") {
                var quoteLines: [String] = []
                while i < lines.count {
                    let qTrimmed = lines[i].trimmingCharacters(in: .whitespaces)
                    if qTrimmed.hasPrefix(">") {
                        var inner = String(qTrimmed.dropFirst())
                        if inner.hasPrefix(" ") {
                            inner.removeFirst()
                        }
                        quoteLines.append(inner)
                        i += 1
                    } else if qTrimmed.isEmpty {
                        break
                    } else {
                        quoteLines.append(lines[i])
                        i += 1
                    }
                }
                let body = quoteLines.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
                if !body.isEmpty {
                    blocks.append(.blockquote(body))
                }
                continue
            }

            // 5. GFM Pipe Table
            if i + 1 < lines.count,
               line.contains("|"),
               isTableSeparator(lines[i + 1]) {
                let headers = splitTableRow(line)
                i += 2
                var rows: [[String]] = []
                while i < lines.count {
                    let rowLine = lines[i]
                    let rowTrimmed = rowLine.trimmingCharacters(in: .whitespaces)
                    if rowTrimmed.isEmpty || !rowTrimmed.contains("|") {
                        break
                    }
                    rows.append(splitTableRow(rowLine))
                    i += 1
                }
                if !headers.isEmpty {
                    blocks.append(.table(headers: headers, rows: rows))
                    continue
                }
            }

            // 6. List (unordered, ordered, task)
            if let firstItem = parseListItem(line) {
                var items: [MarkdownListItem] = [firstItem]
                i += 1
                while i < lines.count {
                    let next = lines[i]
                    let nextTrimmed = next.trimmingCharacters(in: .whitespaces)
                    if nextTrimmed.isEmpty {
                        // Look ahead one line: keep a loose list together if followed by another list item.
                        if i + 1 < lines.count, parseListItem(lines[i + 1]) != nil {
                            i += 1
                            continue
                        }
                        break
                    }
                    if let item = parseListItem(next) {
                        items.append(item)
                        i += 1
                    } else if isBlockBoundary(next, nextLine: i + 1 < lines.count ? lines[i + 1] : nil) {
                        break
                    } else {
                        // Continuation line attached to previous list item.
                        items[items.count - 1].text += "\n" + nextTrimmed
                        i += 1
                    }
                }
                blocks.append(.list(items))
                continue
            }

            // 7. Paragraph
            var paraLines: [String] = [trimmed]
            i += 1
            while i < lines.count {
                let next = lines[i]
                let nextTrimmed = next.trimmingCharacters(in: .whitespaces)
                if nextTrimmed.isEmpty {
                    break
                }
                if isBlockBoundary(next, nextLine: i + 1 < lines.count ? lines[i + 1] : nil) {
                    break
                }
                paraLines.append(nextTrimmed)
                i += 1
            }
            blocks.append(.paragraph(paraLines.joined(separator: "\n")))
        }

        return blocks
    }

    private static func isBlockBoundary(_ line: String, nextLine: String?) -> Bool {
        let trimmed = line.trimmingCharacters(in: .whitespaces)
        if parseFenceOpen(line) != nil
            || parseHeading(line) != nil
            || isThematicBreak(trimmed)
            || trimmed.hasPrefix(">")
            || parseListItem(line) != nil {
            return true
        }
        if let nextLine, line.contains("|"), isTableSeparator(nextLine) {
            return true
        }
        return false
    }

    private static func parseFenceOpen(_ line: String) -> (char: Character, count: Int, language: String?)? {
        let trimmed = line.drop(while: { $0 == " " })
        let leadingSpaces = line.distance(from: line.startIndex, to: trimmed.startIndex)
        guard leadingSpaces <= 3, let first = trimmed.first, first == "`" || first == "~" else {
            return nil
        }
        let count = trimmed.prefix(while: { $0 == first }).count
        guard count >= 3 else { return nil }
        let rest = trimmed.dropFirst(count).trimmingCharacters(in: .whitespaces)
        if first == "`" && rest.contains("`") {
            return nil
        }
        let lang = rest.split(whereSeparator: \.isWhitespace).first.map(String.init)
        return (first, count, lang)
    }

    private static func isFenceClose(_ line: String, fenceChar: Character, minCount: Int) -> Bool {
        let trimmed = line.trimmingCharacters(in: .whitespaces)
        guard !trimmed.isEmpty, trimmed.allSatisfy({ $0 == fenceChar }) else {
            return false
        }
        return trimmed.count >= minCount
    }

    private static func parseHeading(_ line: String) -> (level: Int, text: String)? {
        let trimmed = line.drop(while: { $0 == " " })
        let leadingSpaces = line.distance(from: line.startIndex, to: trimmed.startIndex)
        guard leadingSpaces <= 3 else { return nil }
        let hashes = trimmed.prefix(while: { $0 == "#" })
        let level = hashes.count
        guard (1...6).contains(level) else { return nil }
        let afterHashes = trimmed.dropFirst(level)
        guard afterHashes.isEmpty || afterHashes.first == " " || afterHashes.first == "\t" else {
            return nil
        }
        var content = afterHashes.trimmingCharacters(in: .whitespaces)
        // Strip optional closing `###` sequence preceded by space.
        while content.hasSuffix("#") {
            let withoutHash = content.dropLast()
            if withoutHash.last == " " || withoutHash.last == "#" || withoutHash.isEmpty {
                content = String(withoutHash)
            } else {
                break
            }
        }
        content = content.trimmingCharacters(in: .whitespaces)
        guard !content.isEmpty else { return nil }
        return (level, content)
    }

    private static func isThematicBreak(_ trimmed: String) -> Bool {
        let compact = trimmed.filter { $0 != " " && $0 != "\t" }
        guard compact.count >= 3, let first = compact.first else { return false }
        guard first == "-" || first == "*" || first == "_" else { return false }
        return compact.allSatisfy { $0 == first }
    }

    private static func parseListItem(_ line: String) -> MarkdownListItem? {
        var indentSpaces = 0
        var idx = line.startIndex
        while idx < line.endIndex {
            if line[idx] == " " {
                indentSpaces += 1
            } else if line[idx] == "\t" {
                indentSpaces += 2
            } else {
                break
            }
            idx = line.index(after: idx)
        }
        let rest = line[idx...]
        let indentLevel = indentSpaces / 2

        // Unordered list: `- `, `* `, `+ `
        if let first = rest.first, first == "-" || first == "*" || first == "+" {
            let afterMarker = rest.dropFirst()
            if afterMarker.first == " " || afterMarker.first == "\t" {
                let text = afterMarker.trimmingCharacters(in: .whitespaces)
                if text.hasPrefix("[ ] ") {
                    return MarkdownListItem(
                        indentLevel: indentLevel,
                        marker: .task(checked: false),
                        text: String(text.dropFirst(4))
                    )
                }
                if text.hasPrefix("[x] ") || text.hasPrefix("[X] ") {
                    return MarkdownListItem(
                        indentLevel: indentLevel,
                        marker: .task(checked: true),
                        text: String(text.dropFirst(4))
                    )
                }
                if !text.isEmpty {
                    return MarkdownListItem(indentLevel: indentLevel, marker: .bullet, text: text)
                }
            }
        }

        // Ordered list: `1. ` or `1) `
        let digits = rest.prefix(while: { $0.isNumber })
        if !digits.isEmpty, digits.count <= 4, let num = Int(digits) {
            let afterDigits = rest.dropFirst(digits.count)
            if let punct = afterDigits.first, punct == "." || punct == ")" {
                let afterPunct = afterDigits.dropFirst()
                if afterPunct.first == " " || afterPunct.first == "\t" {
                    let text = afterPunct.trimmingCharacters(in: .whitespaces)
                    if !text.isEmpty {
                        return MarkdownListItem(
                            indentLevel: indentLevel,
                            marker: .ordered(num),
                            text: text
                        )
                    }
                }
            }
        }

        return nil
    }

    private static func isTableSeparator(_ line: String) -> Bool {
        let trimmed = line.trimmingCharacters(in: .whitespaces)
        guard trimmed.contains("|"), trimmed.contains("-") else { return false }
        return trimmed.allSatisfy { $0 == "|" || $0 == "-" || $0 == ":" || $0 == " " || $0 == "\t" }
    }

    private static func splitTableRow(_ line: String) -> [String] {
        var s = line.trimmingCharacters(in: .whitespaces)
        if s.hasPrefix("|") { s.removeFirst() }
        if s.hasSuffix("|") && !s.hasSuffix("\\|") { s.removeLast() }

        var cells: [String] = []
        var current = ""
        var escaped = false
        for ch in s {
            if escaped {
                current.append(ch)
                escaped = false
            } else if ch == "\\" {
                escaped = true
            } else if ch == "|" {
                cells.append(current.trimmingCharacters(in: .whitespaces))
                current = ""
            } else {
                current.append(ch)
            }
        }
        if escaped { current.append("\\") }
        cells.append(current.trimmingCharacters(in: .whitespaces))
        return cells
    }
}
