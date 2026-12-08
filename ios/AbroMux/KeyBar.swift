import SwiftTerm
import UIKit

/// The keys over the keyboard a terminal needs and the keyboard lacks:
/// Escape, Control and Option (held for the next key, or locked with a
/// double tap), Tab, arrows that repeat while held, the shell's
/// punctuation, and Paste. Keys look and click like the keyboard's own,
/// with a light tap you can feel (Settings > Haptic Feedback).
final class KeyBar: UIInputView, UIInputViewAudioFeedback {
    /// A key by the server's name (`escape`, `up`, `tab`…).
    var onKey: ((String) -> Void)?
    /// Text, as typed.
    var onText: ((String) -> Void)?
    var onPaste: (() -> Void)?

    private weak var terminal: TerminalView?
    private let scroll = UIScrollView()
    private let stack = UIStackView()
    private var ctrl: KeyButton!
    private var alt: KeyButton!
    private var ctrlLocked = false
    private var altLocked = false
    private var repeatTimer: Timer?
    private let haptic = UIImpactFeedbackGenerator(style: .light)
    private var observers: [NSObjectProtocol] = []

    var enableInputClicksWhenVisible: Bool { true }

    init(terminal: TerminalView) {
        self.terminal = terminal
        let phone = UIDevice.current.userInterfaceIdiom == .phone
        super.init(frame: CGRect(x: 0, y: 0, width: 0, height: phone ? 46 : 54), inputViewStyle: .keyboard)
        allowsSelfSizing = true
        autoresizingMask = .flexibleWidth
        build()
        // SwiftTerm lets go of Control/Option after the next key; follow it.
        observers.append(NotificationCenter.default.addObserver(
            forName: .terminalViewControlModifierReset, object: terminal, queue: .main
        ) { [weak self] _ in MainActor.assumeIsolated { self?.modifierReleased(control: true) } })
        observers.append(NotificationCenter.default.addObserver(
            forName: .terminalViewMetaModifierReset, object: terminal, queue: .main
        ) { [weak self] _ in MainActor.assumeIsolated { self?.modifierReleased(control: false) } })
    }

    required init?(coder: NSCoder) { fatalError() }

    deinit {
        for o in observers { NotificationCenter.default.removeObserver(o) }
    }

    override var intrinsicContentSize: CGSize { CGSize(width: UIView.noIntrinsicMetric, height: frame.height) }

    private func build() {
        scroll.showsHorizontalScrollIndicator = false
        scroll.alwaysBounceHorizontal = true
        scroll.delaysContentTouches = false
        scroll.translatesAutoresizingMaskIntoConstraints = false
        stack.axis = .horizontal
        stack.spacing = 6
        stack.alignment = .fill
        stack.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(stack)
        addSubview(scroll)

        let hide = KeyButton(symbol: "keyboard.chevron.compact.down", label: "Hide Keyboard")
        hide.addAction(UIAction { [weak self] _ in
            self?.feel()
            _ = self?.terminal?.resignFirstResponder()
        }, for: .touchUpInside)
        hide.translatesAutoresizingMaskIntoConstraints = false
        addSubview(hide)

        NSLayoutConstraint.activate([
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor),
            scroll.topAnchor.constraint(equalTo: topAnchor),
            scroll.bottomAnchor.constraint(equalTo: bottomAnchor),
            scroll.trailingAnchor.constraint(equalTo: hide.leadingAnchor, constant: -2),
            stack.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor, constant: 6),
            stack.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor, constant: -6),
            stack.topAnchor.constraint(equalTo: scroll.frameLayoutGuide.topAnchor, constant: 6),
            stack.bottomAnchor.constraint(equalTo: scroll.frameLayoutGuide.bottomAnchor, constant: -6),
            hide.trailingAnchor.constraint(equalTo: safeAreaLayoutGuide.trailingAnchor, constant: -6),
            hide.topAnchor.constraint(equalTo: topAnchor, constant: 6),
            hide.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -6),
            hide.widthAnchor.constraint(equalToConstant: 44),
        ])

        add(KeyButton(text: "esc", label: "Escape", wide: true)) { $0.onKey?("escape") }
        ctrl = KeyButton(text: "ctrl", label: "Control", wide: true)
        ctrl.addAction(UIAction { [weak self] _ in self?.toggle(control: true) }, for: .touchUpInside)
        stack.addArrangedSubview(ctrl)
        alt = KeyButton(text: "opt", label: "Option", wide: true)
        alt.addAction(UIAction { [weak self] _ in self?.toggle(control: false) }, for: .touchUpInside)
        stack.addArrangedSubview(alt)
        add(KeyButton(symbol: "arrow.right.to.line", label: "Tab")) { $0.onKey?("tab") }
        for (sym, key, label) in [("arrow.left", "left", "Left"), ("arrow.up", "up", "Up"),
                                  ("arrow.down", "down", "Down"), ("arrow.right", "right", "Right")] {
            addRepeating(KeyButton(symbol: sym, label: label)) { $0.onKey?(key) }
        }
        stack.addArrangedSubview(Separator())
        for ch in ["|", "~", "/", "-", "_", "*", "&", "$", ">", "<", ":", ";", "`", "'", "\"", "\\", "[", "]", "{", "}", "(", ")", "=", "!", "?", "#", "%", "^", "@"] {
            add(KeyButton(text: ch, label: ch)) { $0.typeChar(ch) }
        }
        stack.addArrangedSubview(Separator())
        add(KeyButton(symbol: "doc.on.clipboard", label: "Paste")) { $0.onPaste?() }
    }

    private func add(_ b: KeyButton, _ run: @escaping (KeyBar) -> Void) {
        b.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            self.feel()
            run(self)
        }, for: .touchUpInside)
        stack.addArrangedSubview(b)
    }

    /// Fires on touch down, then repeats while held, as the keyboard's
    /// delete key does.
    private func addRepeating(_ b: KeyButton, _ run: @escaping (KeyBar) -> Void) {
        b.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            self.feel()
            run(self)
            self.repeatTimer?.invalidate()
            self.repeatTimer = Timer.scheduledTimer(withTimeInterval: 0.4, repeats: false) { [weak self] _ in
                MainActor.assumeIsolated {
                    self?.repeatTimer = Timer.scheduledTimer(withTimeInterval: 0.07, repeats: true) { [weak self] _ in
                        MainActor.assumeIsolated {
                            guard let self else { return }
                            run(self)
                        }
                    }
                }
            }
        }, for: .touchDown)
        for e: UIControl.Event in [.touchUpInside, .touchUpOutside, .touchCancel, .touchDragExit] {
            b.addAction(UIAction { [weak self] _ in
                self?.repeatTimer?.invalidate()
                self?.repeatTimer = nil
            }, for: e)
        }
        stack.addArrangedSubview(b)
    }

    /// A punctuation key, with Control or Option if they're on.
    private func typeChar(_ ch: String) {
        guard let t = terminal else { onText?(ch); return }
        if t.controlModifier || t.metaModifier {
            // Through SwiftTerm, which applies the modifiers and resets them.
            t.insertText(ch)
        } else {
            onText?(ch)
        }
    }

    private var lastTap: (control: Bool, at: Date)?

    /// One tap: for the next key. A second tap quickly: locked until tapped again.
    private func toggle(control: Bool) {
        feel()
        guard let t = terminal else { return }
        let on = control ? t.controlModifier : t.metaModifier
        let locked = control ? ctrlLocked : altLocked
        let now = Date()
        if on, !locked, let l = lastTap, l.control == control, now.timeIntervalSince(l.at) < 0.35 {
            setLocked(control, true)
        } else if on {
            setLocked(control, false)
            if control { t.controlModifier = false } else { t.metaModifier = false }
        } else {
            if control { t.controlModifier = true } else { t.metaModifier = true }
        }
        lastTap = (control, now)
        refresh()
    }

    private func setLocked(_ control: Bool, _ v: Bool) {
        if control { ctrlLocked = v } else { altLocked = v }
    }

    private func modifierReleased(control: Bool) {
        guard let t = terminal else { return }
        if control ? ctrlLocked : altLocked {
            // Locked: on again for the next key.
            if control { t.controlModifier = true } else { t.metaModifier = true }
        }
        refresh()
    }

    private func refresh() {
        guard let t = terminal else { return }
        ctrl.state(on: t.controlModifier, locked: ctrlLocked)
        alt.state(on: t.metaModifier, locked: altLocked)
    }

    private func feel() {
        UIDevice.current.playInputClick()
        if Prefs.haptics { haptic.impactOccurred(intensity: 0.6) }
    }
}

/// A key cap: the keyboard's own colors, a shadow under it, darker while pressed.
private final class KeyButton: UIButton {
    private var on = false
    private var locked = false

    convenience init(text: String, label: String, wide: Bool = false) {
        self.init(frame: .zero)
        setTitle(text, for: .normal)
        titleLabel?.font = text.count > 1
            ? .systemFont(ofSize: 14, weight: .medium)
            : .monospacedSystemFont(ofSize: 18, weight: .regular)
        accessibilityLabel = label
        widthAnchor.constraint(greaterThanOrEqualToConstant: wide ? 46 : 34).isActive = true
        style()
    }

    convenience init(symbol: String, label: String) {
        self.init(frame: .zero)
        setImage(UIImage(systemName: symbol, withConfiguration: UIImage.SymbolConfiguration(pointSize: 15, weight: .medium)),
                 for: .normal)
        accessibilityLabel = label
        widthAnchor.constraint(greaterThanOrEqualToConstant: 40).isActive = true
        style()
    }

    private func style() {
        contentEdgeInsets = UIEdgeInsets(top: 0, left: 8, bottom: 0, right: 8)
        layer.cornerRadius = 7
        layer.cornerCurve = .continuous
        layer.shadowColor = UIColor.black.cgColor
        layer.shadowOpacity = 0.3
        layer.shadowOffset = CGSize(width: 0, height: 1)
        layer.shadowRadius = 0
        paint()
    }

    override var isHighlighted: Bool { didSet { paint() } }

    override func traitCollectionDidChange(_ previous: UITraitCollection?) {
        super.traitCollectionDidChange(previous)
        paint()
    }

    func state(on: Bool, locked: Bool) {
        self.on = on
        self.locked = locked
        accessibilityValue = locked ? "Locked" : on ? "On" : nil
        paint()
    }

    private func paint() {
        let dark = traitCollection.userInterfaceStyle == .dark
        let cap = dark ? UIColor(white: 0.42, alpha: 1) : .white
        let pressed = dark ? UIColor(white: 0.28, alpha: 1) : UIColor(white: 0.74, alpha: 1)
        if on {
            backgroundColor = isHighlighted ? .systemBlue.withAlphaComponent(0.7) : .systemBlue
            tintColor = .white
            setTitleColor(.white, for: .normal)
        } else {
            backgroundColor = isHighlighted ? pressed : cap
            tintColor = .label
            setTitleColor(.label, for: .normal)
        }
        // Locked: underlined, as Caps Lock shows it.
        if let t = title(for: .normal) {
            setAttributedTitle(NSAttributedString(string: t, attributes: [
                .font: titleLabel?.font as Any,
                .foregroundColor: on ? UIColor.white : UIColor.label,
                .underlineStyle: locked ? NSUnderlineStyle.single.rawValue : 0,
            ]), for: .normal)
        }
    }
}

private final class Separator: UIView {
    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .separator
        widthAnchor.constraint(equalToConstant: 1).isActive = true
    }

    required init?(coder: NSCoder) { fatalError() }

    override func layoutSubviews() {
        super.layoutSubviews()
        layer.cornerRadius = 0.5
    }
}
