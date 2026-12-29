import SwiftUI
#if DEBUG
    import notify
#endif

/// The title belongs to the page, under the transparent navigation bar. Only the
/// controls belong to UIKit, so an interactive pop moves each title with its page.
@available(iOS 26, *)
struct PageHeader<Title: View>: View {
    var chatSwipe: Binding<Bool>? = nil
    @ViewBuilder let title: (CGFloat) -> Title
    @State private var bar = BarLayout()

    var body: some View {
        title(bar.margin)
            .imageScale(.large)
            .frame(height: RipcordTheme.Size.touch)
            .frame(maxWidth: .infinity)
            .frame(height: bar.height, alignment: .top)
            .background {
                if chatSwipe != nil { RipcordTheme.palette.navigation.ignoresSafeArea(edges: [.horizontal, .top]) }
            }
            .offset(y: -bar.height)
            .opacity(bar.height > 0 ? 1 : 0)
            .background(BarObserver(layout: $bar, chatSwipe: chatSwipe))
            .allowsHitTesting(false)
    }
}

private struct BarLayout: Equatable {
    var height: CGFloat = 0
    var margin: CGFloat = 0
}

private struct BarObserver: UIViewControllerRepresentable {
    @Binding var layout: BarLayout
    let chatSwipe: Binding<Bool>?

    func makeUIViewController(context: Context) -> Observer { Observer() }

    func updateUIViewController(_ controller: Observer, context: Context) {
        controller.chatSwipe = chatSwipe
        controller.onLayout = { if layout != $0 { layout = $0 } }
    }

    static func dismantleUIViewController(_ controller: Observer, coordinator: ()) {
        controller.restore()
    }

    final class Observer: UIViewController {
        var onLayout: ((BarLayout) -> Void)?
        var chatSwipe: Binding<Bool>?
        private weak var maskedBar: UINavigationBar?
        private let cover = UIView()

        override func viewDidLayoutSubviews() {
            super.viewDidLayoutSubviews()
            guard let bar = navigationController?.navigationBar, bar.bounds.height > 0 else { return }
            let layout = BarLayout(height: bar.bounds.height, margin: bar.directionalLayoutMargins.leading)
            DispatchQueue.main.async { [weak self] in self?.onLayout?(layout) }
        }

        override func viewWillDisappear(_ animated: Bool) {
            super.viewWillDisappear(animated)
            guard let chatSwipe, let navigationController, let transition = navigationController.transitionCoordinator,
                transition.isInteractive, navigationController.navigationBar.mask == nil else { return }
            // Hiding the bar itself collapses the incoming page's safe area. A mask
            // keeps both layouts stable through the gesture and its settling animation.
            chatSwipe.wrappedValue = true
            maskedBar = navigationController.navigationBar
            maskedBar?.mask = cover
            #if DEBUG
                if let name = ProcessInfo.processInfo.environment["RIPCORD_TEST_POP_CANCELLED"] {
                    transition.notifyWhenInteractionChanges { context in
                        if context.isCancelled { notify_post(name) }
                    }
                }
            #endif
        }

        // Cancellation returns to this page; completion leaves it. Dismantling
        // handles replacement of the route before either callback can run.
        override func viewDidAppear(_ animated: Bool) {
            super.viewDidAppear(animated)
            restore()
        }

        override func viewDidDisappear(_ animated: Bool) {
            super.viewDidDisappear(animated)
            restore()
        }

        func restore() {
            guard let bar = maskedBar else { return }
            maskedBar = nil
            chatSwipe?.wrappedValue = false
            guard bar.mask === cover else { return }
            bar.mask = nil
            guard !UIAccessibility.isReduceMotionEnabled else { return }
            let fade = CABasicAnimation(keyPath: "opacity")
            fade.fromValue = 0
            fade.duration = 0.15
            bar.layer.add(fade, forKey: "ripcord.controls")
        }
    }
}
