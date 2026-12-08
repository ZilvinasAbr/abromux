import SwiftUI
import UIKit

/// A terminal's text to select and copy, from holding the terminal: the
/// system's own selection (handles, magnifier, Copy, Share), opened at the
/// line that was held, with that line selected.
struct SelectText: Identifiable {
    let id = UUID()
    let text: String
    let line: Int
}

struct SelectTextView: View {
    let item: SelectText
    var background: UIColor = .black
    var foreground: UIColor = UIColor(white: 0.9, alpha: 1)
    @Environment(\.dismiss) private var dismiss
    @State private var copied = false

    /// Without the blank rows under the last output.
    private var text: String {
        var lines = item.text.components(separatedBy: "\n")
        while let last = lines.last, last.trimmingCharacters(in: .whitespaces).isEmpty, lines.count > 1 {
            lines.removeLast()
        }
        return lines.joined(separator: "\n")
    }

    var body: some View {
        NavigationStack {
            SelectableText(text: text, line: item.line, background: background, foreground: foreground)
                .ignoresSafeArea(edges: .bottom)
                .navigationTitle("Select Text")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) { Button("Done") { dismiss() } }
                    ToolbarItem(placement: .primaryAction) {
                        Button {
                            UIPasteboard.general.string = text
                            UINotificationFeedbackGenerator().notificationOccurred(.success)
                            copied = true
                        } label: {
                            Label(copied ? "Copied" : "Copy All", systemImage: copied ? "checkmark" : "doc.on.doc")
                                .labelStyle(.titleAndIcon)
                        }
                    }
                }
        }
        .presentationDetents([.large])
        .presentationDragIndicator(.visible)
    }
}

private struct SelectableText: UIViewRepresentable {
    let text: String
    let line: Int
    let background: UIColor
    let foreground: UIColor

    func makeUIView(context: Context) -> UITextView {
        let v = UITextView()
        v.isEditable = false
        v.isSelectable = true
        v.alwaysBounceVertical = true
        v.font = UIFont.monospacedSystemFont(ofSize: 12, weight: .regular)
        v.backgroundColor = background
        v.textColor = foreground
        v.tintColor = .systemBlue
        v.textContainerInset = UIEdgeInsets(top: 10, left: 8, bottom: 40, right: 8)
        v.dataDetectorTypes = [.link]
        v.text = text
        // The held line, selected, so the handles are there to drag.
        DispatchQueue.main.async {
            guard let r = Self.range(of: line, in: text) else { return }
            v.layoutIfNeeded()
            v.scrollRangeToVisible(r)
            v.becomeFirstResponder()
            v.selectedRange = r
        }
        return v
    }

    func updateUIView(_ v: UITextView, context: Context) {}

    /// The line's characters (UTF-16, as UITextView counts), without its indent.
    static func range(of line: Int, in text: String) -> NSRange? {
        let ns = text as NSString
        var start = 0
        for _ in 0..<line {
            let r = ns.range(of: "\n", range: NSRange(location: start, length: ns.length - start))
            if r.location == NSNotFound { return nil }
            start = r.location + 1
        }
        let rest = NSRange(location: start, length: ns.length - start)
        let nl = ns.range(of: "\n", range: rest)
        var end = nl.location == NSNotFound ? ns.length : nl.location
        while end > start, ns.character(at: end - 1) == 32 { end -= 1 }
        var s = start
        while s < end, ns.character(at: s) == 32 { s += 1 }
        return s < end ? NSRange(location: s, length: end - s) : NSRange(location: start, length: 0)
    }
}
