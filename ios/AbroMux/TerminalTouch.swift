import SwiftTerm
import UIKit

/// SwiftTerm's view with touch made for what runs in abromux's terminals:
///
/// - In a full-screen program (Claude Code, an editor, anything with
///   mouse reporting or on the alternate screen), a vertical swipe scrolls
///   it: wheel notches where the program reads the mouse, Up/Down where it
///   doesn't. It keeps going after the finger lifts, as a scroll view does.
///   SwiftTerm would send the drag as a mouse drag instead, which programs
///   take as selecting text, so nothing scrolled.
/// - Elsewhere the view scrolls its own history, as before.
/// - Holding the terminal opens its text to select and copy (`onSelectText`).
/// - Pinching changes the font size a step at a time (`onZoom`).
final class TouchTerminalView: TerminalView {
    /// Lines to scroll (positive: back, toward older output), at the cell
    /// the swipe started on (1-based), and whether the program reads the mouse.
    var onScroll: ((_ lines: Int, _ col: Int, _ row: Int, _ mouse: Bool) -> Void)?
    /// The buffer's text, and the line held (0-based, in that text).
    var onSelectText: ((_ text: String, _ line: Int) -> Void)?
    /// +1 or -1: a pinch step.
    var onZoom: ((Int) -> Void)?

    private var swipe: UIPanGestureRecognizer?
    private var accum: CGFloat = 0
    private var lastY: CGFloat = 0
    private var anchor = (col: 1, row: 1)
    private var mouse = false
    private var momentum: CADisplayLink?
    private var velocity: CGFloat = 0
    private var lastFrame: CFTimeInterval = 0
    private let tick = UISelectionFeedbackGenerator()

    /// Swap SwiftTerm's hold (an empty edit menu) and add ours. Once.
    func install() {
        guard swipe == nil else { return }
        for g in gestureRecognizers ?? [] where g is UILongPressGestureRecognizer {
            removeGestureRecognizer(g)
        }
        let hold = UILongPressGestureRecognizer(target: self, action: #selector(held(_:)))
        hold.minimumPressDuration = 0.45
        addGestureRecognizer(hold)

        let pan = UIPanGestureRecognizer(target: self, action: #selector(panned(_:)))
        pan.maximumNumberOfTouches = 1
        addGestureRecognizer(pan)
        // History scrolling waits to see whether this is a program's swipe.
        panGestureRecognizer.require(toFail: pan)
        swipe = pan

        let pinch = UIPinchGestureRecognizer(target: self, action: #selector(pinched(_:)))
        addGestureRecognizer(pinch)
    }

    /// SwiftTerm adds a drag-as-mouse gesture here; swiping scrolls instead.
    override func mouseModeChanged(source: Terminal) {}

    /// A program that takes the screen: it scrolls itself.
    private var fullScreen: Bool {
        let t = getTerminal()
        return t.mouseMode != .off || t.isCurrentBufferAlternate
    }

    private var lineHeight: CGFloat { max(8, ceil(font.lineHeight)) }

    // MARK: Swipe to scroll

    override func gestureRecognizerShouldBegin(_ g: UIGestureRecognizer) -> Bool {
        guard g === swipe, let pan = g as? UIPanGestureRecognizer else { return super.gestureRecognizerShouldBegin(g) }
        guard fullScreen else { return false }
        let v = pan.velocity(in: self)
        return abs(v.y) > abs(v.x)
    }

    @objc private func panned(_ g: UIPanGestureRecognizer) {
        switch g.state {
        case .began:
            stopMomentum()
            accum = 0
            lastY = 0
            mouse = getTerminal().mouseMode != .off
            let p = g.location(in: self)
            let advance = ("W" as NSString).size(withAttributes: [.font: font]).width
            let t = getTerminal()
            anchor = (
                col: max(1, min(t.cols, Int(p.x / max(1, advance)) + 1)),
                row: max(1, min(t.rows, Int((p.y - contentOffset.y) / lineHeight) + 1))
            )
        case .changed:
            let y = g.translation(in: self).y
            move(by: y - lastY)
            lastY = y
        case .ended:
            startMomentum(g.velocity(in: self).y)
        default:
            break
        }
    }

    private func move(by dy: CGFloat) {
        accum += dy / lineHeight
        let lines = Int(accum.rounded(.towardZero))
        guard lines != 0 else { return }
        accum -= CGFloat(lines)
        onScroll?(max(-40, min(40, lines)), anchor.col, anchor.row, mouse)
    }

    /// Keep scrolling after a flick, slowing as a scroll view does.
    private func startMomentum(_ v: CGFloat) {
        guard abs(v) > 120 else { return }
        velocity = v
        lastFrame = 0
        let link = CADisplayLink(target: self, selector: #selector(step(_:)))
        link.add(to: .main, forMode: .common)
        momentum = link
    }

    @objc private func step(_ link: CADisplayLink) {
        let now = link.timestamp
        let dt = lastFrame == 0 ? link.duration : now - lastFrame
        lastFrame = now
        velocity *= pow(0.996, CGFloat(dt * 1000))
        if abs(velocity) < 40 || !fullScreen { return stopMomentum() }
        move(by: velocity * CGFloat(dt))
    }

    private func stopMomentum() {
        momentum?.invalidate()
        momentum = nil
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        // A finger down stops a flick, as it would a scroll view.
        stopMomentum()
        super.touchesBegan(touches, with: event)
    }

    // MARK: Hold to select

    @objc private func held(_ g: UILongPressGestureRecognizer) {
        guard g.state == .began else { return }
        stopMomentum()
        let t = getTerminal()
        let text = String(decoding: t.getBufferAsData(), as: UTF8.self)
        let row = Int((g.location(in: self).y - contentOffset.y) / lineHeight)
        let line = t.getTopVisibleRow() + max(0, min(t.rows - 1, row))
        UIImpactFeedbackGenerator(style: .medium).impactOccurred()
        onSelectText?(text, line)
    }

    // MARK: Pinch to zoom

    @objc private func pinched(_ g: UIPinchGestureRecognizer) {
        guard g.state == .changed else { return }
        if g.scale > 1.18 {
            g.scale = 1
            tick.selectionChanged()
            onZoom?(1)
        } else if g.scale < 0.85 {
            g.scale = 1
            tick.selectionChanged()
            onZoom?(-1)
        }
    }
}
