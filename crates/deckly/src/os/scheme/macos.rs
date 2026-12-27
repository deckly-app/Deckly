//! macOS: `Info.plist` names the scheme, and Launch Services knows an app
//! bundle once it saw it. It looks in the Applications folders, but not
//! where Homebrew keeps the app, so Deckly shows it its bundle.
//!
//! The system opens a link with an Apple event to the app, also right after
//! it started the app for it. winit does not handle that event.

use crate::link::Link;
use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{AnyThread, define_class, msg_send, sel};
use objc2_app_kit::{NSApplicationWillFinishLaunchingNotification, NSWorkspace};
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSBundle, NSNotification, NSNotificationCenter,
    NSString, NSURL,
};
use std::ffi::c_void;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::OnceLock;

/// `kInternetEventClass` and `kAEGetURL`, both "GURL".
const GET_URL: u32 = u32::from_be_bytes(*b"GURL");
/// `keyDirectObject`.
const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");

type Handler = Box<dyn Fn(Link) + Send + Sync>;
static HANDLER: OnceLock<Handler> = OnceLock::new();

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSRegisterURL(url: *const c_void, update: u8) -> i32;
}

pub fn register(_: &Path) -> Result<(), String> {
    let bundle = NSBundle::mainBundle().bundleURL();
    let is_app = bundle
        .pathExtension()
        .is_some_and(|e| e.to_string().eq_ignore_ascii_case("app"));
    if !is_app {
        // A bare program has no Info.plist to name the scheme in.
        return Ok(());
    }
    let link = NSURL::URLWithString(&NSString::from_str("deckly://install/x"));
    let link = link.ok_or("macOS does not read the link")?;
    if NSWorkspace::sharedWorkspace()
        .URLForApplicationToOpenURL(&link)
        .is_some()
    {
        return Ok(());
    }
    // SAFETY: an NSURL is toll-free bridged to the CFURL that this wants, and
    // `bundle` is alive for the whole call.
    let status = unsafe { LSRegisterURL(Retained::as_ptr(&bundle).cast(), 0) };
    match status {
        0 => Ok(()),
        e => Err(format!("Launch Services gave error {e}")),
    }
}

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this one has no
    // state and no `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "DecklyLinkReceiver"]
    struct Receiver;

    impl Receiver {
        // SAFETY: the signature of an Apple event handler: two descriptors
        // that live for the call, and no result.
        #[unsafe(method(handleLink:withReply:))]
        fn handle_link(&self, event: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
            let url = event
                .paramDescriptorForKeyword(DIRECT_OBJECT)
                .and_then(|d| d.stringValue());
            let link = url.map_or(Link::Bad, |url| Link::parse(&url.to_string()));
            if let Some(handler) = HANDLER.get() {
                handler(link);
            }
        }
    }
);

impl Receiver {
    fn new() -> Retained<Self> {
        // SAFETY: `init` of NSObject takes nothing and returns the object.
        unsafe { msg_send![Self::alloc(), init] }
    }
}

/// Calls `handler` on the main thread for each link. Call once, on the main
/// thread, before the event loop runs: the link that started the app comes
/// while it finishes launching.
pub fn listen(handler: impl Fn(Link) + Send + Sync + 'static) {
    if HANDLER.set(Box::new(handler)).is_err() {
        return;
    }
    // AppKit sets its own handlers up while it launches, so this one follows
    // at the notification that Apple names for it.
    let ready = block2::RcBlock::new(move |_: NonNull<NSNotification>| {
        let receiver = Receiver::new();
        // SAFETY: the receiver has this method with the signature of an
        // event handler.
        unsafe {
            NSAppleEventManager::sharedAppleEventManager()
                .setEventHandler_andSelector_forEventClass_andEventID(
                    &receiver,
                    sel!(handleLink:withReply:),
                    GET_URL,
                    GET_URL,
                );
        }
        // The manager does not keep it alive. It stays while Deckly runs.
        std::mem::forget(receiver);
    });
    // SAFETY: the name is a constant of AppKit, set when the library loads.
    let name = unsafe { NSApplicationWillFinishLaunchingNotification };
    // SAFETY: no object or queue is given, so the block runs where the
    // notification is posted, on the main thread. It ignores its argument
    // and the center keeps a copy of it.
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(name),
            None,
            None,
            &ready,
        )
    };
    // The center stops calling the block when the observer goes.
    std::mem::forget(observer);
}
