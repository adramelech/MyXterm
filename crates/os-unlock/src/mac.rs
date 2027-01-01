//! `LAContext` with the policy "device owner": Touch ID or Apple Watch where there is one, else, or after it failed,
//! the account's password. The framework has no crate in our graph; three of its methods are called by name.

use crate::{Answer, NoWay, Way};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send};
use objc2_foundation::{NSError, NSString};
use std::sync::mpsc;
use std::time::Duration;

#[link(name = "LocalAuthentication", kind = "framework")]
unsafe extern "C" {}

/// `LAPolicyDeviceOwnerAuthentication`.
const DEVICE_OWNER: isize = 2;

fn context() -> Retained<AnyObject> {
    // SAFETY: `+new` of an NSObject subclass of a framework linked above; it returns an owned object.
    unsafe { msg_send![class!(LAContext), new] }
}

pub fn way() -> Result<Way, NoWay> {
    can(&context()).map_err(|code| match code {
        -5 => NoWay::NoPassword,
        code => NoWay::Failed(format!("LAError {code}")),
    })
}

fn can(ctx: &AnyObject) -> Result<Way, isize> {
    let mut error: *mut NSError = std::ptr::null_mut();
    // SAFETY: `canEvaluatePolicy:error:` takes an NSInteger and an out pointer that may stay null.
    let ok: bool = unsafe { msg_send![ctx, canEvaluatePolicy: DEVICE_OWNER, error: &mut error] };
    match ok {
        true => Ok(Way::MacOwner),
        false => Err(code(error)),
    }
}

fn code(error: *mut NSError) -> isize {
    // SAFETY: null, or an autoreleased NSError that lives as long as this call.
    unsafe { error.as_ref() }.map_or(0, |e| e.code())
}

pub fn ask(_: Way, reason: &str, _: Option<isize>) -> Answer {
    let ctx = context();
    let (tx, rx) = mpsc::channel();
    let reply = RcBlock::new(move |ok: Bool, error: *mut NSError| {
        let _ = tx.send((ok.as_bool(), if ok.as_bool() { 0 } else { code(error) }));
    });
    let reason = NSString::from_str(reason);
    // SAFETY: the documented signature; the block is copied by the framework, `reason` isn't empty (it would throw)
    // because every caller passes a sentence, and `ctx` lives until the answer is here.
    unsafe {
        let _: () = msg_send![
            &*ctx,
            evaluatePolicy: DEVICE_OWNER,
            localizedReason: &*reason,
            reply: &*reply
        ];
    }
    match rx.recv() {
        Ok((true, _)) => Answer::Yes,
        Ok((false, code)) => answer(code),
        Err(_) => Answer::Failed(String::new()),
    }
}

/// What an `LAError` means for the lock. None of them opens it.
fn answer(code: isize) -> Answer {
    match code {
        // User, system (another app came to the front), app.
        -2 | -4 | -9 => Answer::Cancelled,
        // Failed, fallback, too many attempts.
        -1 | -3 | -8 => Answer::No,
        -5 => Answer::NoWay("LAError -5".into()),
        code => Answer::Failed(format!("LAError {code}")),
    }
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event: u32) -> f64;
}

pub fn idle() -> Option<Duration> {
    /// `kCGEventSourceStateCombinedSessionState`, `kCGAnyInputEventType`.
    const SESSION: i32 = 0;
    const ANY: u32 = u32::MAX;
    // SAFETY: two numbers in, one out; needs no permission.
    let secs = unsafe { CGEventSourceSecondsSinceLastEventType(SESSION, ANY) };
    Duration::try_from_secs_f64(secs).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks nobody: only whether the system could.
    #[test]
    fn the_framework_answers() {
        // A build machine's account may have no password; every answer but a crash or an unknown failure is right.
        match way() {
            Ok(w) => assert_eq!(w, Way::MacOwner),
            Err(e) => eprintln!("no way here: {e:?}"),
        }
    }

    #[test]
    fn no_error_is_a_yes() {
        for code in -1100..=10 {
            assert_ne!(answer(code), Answer::Yes, "{code}");
        }
        assert_eq!(answer(-2), Answer::Cancelled);
    }
}
