//! A small macOS app for a test of the Close action to quit
//! (`os::close::macos::tests::an_app_is_asked_to_quit`). AppKit runs only on
//! the main thread of a program, and a test never runs there: libtest keeps
//! it and runs each test on a thread of its own. So the app is a program of
//! its own, which `cargo test` builds with the tests. Elsewhere it does
//! nothing.

#[cfg(target_os = "macos")]
fn main() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    let Some(main_thread) = MainThreadMarker::new() else {
        eprintln!("close_test_app: AppKit needs the main thread");
        std::process::exit(2);
    };
    // Returns never: a request to quit ends the program with status 0.
    NSApplication::sharedApplication(main_thread).run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}
