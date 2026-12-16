//! Real Windows, no person: messages go to the real hidden window, the real timer fires,
//! and injected input resets the real idle clock.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use platform::{Signal, SignalWindow, awake_ms, idle_ms};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEEVENTF_MOVE,
    MOUSEINPUT, SendInput, VK_F24,
};
use windows::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_DEVNOTIFY, RegisterRawInputDevices};
use windows::Win32::UI::WindowsAndMessaging::*;

type Received = Rc<RefCell<Vec<(Signal, Instant)>>>;
// Raw Input has one target window per device class in a process.
static SIGNAL_WINDOW: Mutex<()> = Mutex::new(());

#[test]
fn display_inventory_contains_primary_and_cursor() {
    let inventory = platform::displays().unwrap();
    assert!(!inventory.displays.is_empty());
    assert_eq!(inventory.displays[0].id, inventory.primary);
    assert!(
        inventory
            .displays
            .iter()
            .any(|display| display.id == inventory.cursor)
    );
}

fn signal_window() -> (SignalWindow, Received) {
    let received = Received::default();
    let sink = received.clone();
    let signals =
        SignalWindow::new(move |signal| sink.borrow_mut().push((signal, Instant::now()))).unwrap();
    (signals, received)
}

fn pump(time: Duration) {
    let end = Instant::now() + time;
    let mut message = MSG::default();
    while Instant::now() < end {
        // SAFETY: `message` is a valid MSG that outlives each call.
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            // SAFETY: `message` was just filled in by PeekMessageW.
            unsafe { DispatchMessageW(&message) };
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn os_messages_become_signals_and_other_values_are_ignored() {
    let _guard = SIGNAL_WINDOW.lock().unwrap();
    let (signals, received) = signal_window();
    let window = signals.window();
    assert!(
        signals.focus_assist.is_some(),
        "Focus Assist state readable through WNF"
    );
    // SAFETY: `window` is a live window on this thread; the parameters carry no pointers.
    let send = |message, value: u32| unsafe {
        SendMessageW(
            window,
            message,
            Some(WPARAM(value as usize)),
            Some(LPARAM(0)),
        )
    };
    // Windows needs TRUE back from power broadcasts.
    assert_eq!(send(WM_POWERBROADCAST, PBT_APMSUSPEND).0, 1);
    send(WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC);
    send(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK);
    send(WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK);
    send(WM_POWERBROADCAST, PBT_POWERSETTINGCHANGE);
    // Focus Assist changes arrive posted from a thread-pool thread.
    // SAFETY: as above.
    unsafe { PostMessageW(Some(window), WM_APP + 1, WPARAM(2), LPARAM(0)) }.unwrap();
    pump(Duration::from_millis(20));
    let signals_only: Vec<_> = received
        .take()
        .into_iter()
        .map(|(signal, _)| signal)
        .collect();
    assert_eq!(
        signals_only,
        [
            Signal::Suspend,
            Signal::Resume,
            Signal::Lock,
            Signal::Unlock,
            Signal::FocusAssist(2)
        ]
    );
}

#[test]
fn armed_timer_fires_once_near_its_delay() {
    let _guard = SIGNAL_WINDOW.lock().unwrap();
    let (signals, received) = signal_window();
    let armed = Instant::now();
    signals.arm(50, 0);
    // Long enough for a periodic timer to fire a second time.
    pump(Duration::from_millis(160));
    let fired = received.take();
    assert_eq!(fired.len(), 1, "one-shot timer");
    let late = fired[0].1 - armed;
    assert!(
        (Duration::from_millis(45)..Duration::from_millis(120)).contains(&late),
        "{late:?}"
    );
}

#[test]
fn disarmed_timer_never_fires() {
    let _guard = SIGNAL_WINDOW.lock().unwrap();
    let (signals, received) = signal_window();
    signals.arm(30, 0);
    signals.disarm();
    pump(Duration::from_millis(80));
    assert!(received.borrow().is_empty());
}

#[test]
fn clocks_follow_real_time_and_real_input() {
    let _guard = SIGNAL_WINDOW.lock().unwrap();
    let (_signals, _) = signal_window();
    let start = awake_ms();
    pump(Duration::from_millis(100));
    let passed = awake_ms() - start;
    assert!((90..200).contains(&passed), "{passed} ms");
    assert!(idle_ms() >= 80, "idle clock advanced: {} ms", idle_ms());

    // A zero-distance mouse move counts as input but moves nothing.
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: MOUSEEVENTF_MOVE,
                ..Default::default()
            },
        },
    };
    // SAFETY: one valid INPUT with its correct size.
    assert_eq!(unsafe { SendInput(&[input], size_of::<INPUT>() as i32) }, 1);
    pump(Duration::from_millis(10));
    assert!(idle_ms() < 50, "idle reset by input: {} ms", idle_ms());

    pump(Duration::from_millis(100));
    assert!(idle_ms() >= 80, "idle clock advanced: {} ms", idle_ms());
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_F24,
                dwFlags: KEYEVENTF_KEYUP,
                ..Default::default()
            },
        },
    };
    // SAFETY: one valid INPUT with its correct size.
    assert_eq!(unsafe { SendInput(&[input], size_of::<INPUT>() as i32) }, 1);
    pump(Duration::from_millis(10));
    assert!(idle_ms() < 50, "idle reset by key: {} ms", idle_ms());
}

/// Slint's winit event loop registers its own window for mouse and keyboard Raw Input after
/// the signal window does; Windows keeps only the last registration per process.
#[test]
fn input_still_counts_after_another_window_takes_raw_input() {
    let _guard = SIGNAL_WINDOW.lock().unwrap();
    let (_signals, _) = signal_window();
    // SAFETY: a message-only STATIC window, as winit makes, registered as winit does.
    unsafe {
        let thief = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            windows::core::w!("STATIC"),
            None,
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
        .unwrap();
        let devices = [2, 6].map(|usage| RAWINPUTDEVICE {
            usUsagePage: 1,
            usUsage: usage,
            dwFlags: RIDEV_DEVNOTIFY,
            hwndTarget: thief,
        });
        RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32).unwrap();
    }
    let _ = idle_ms();
    pump(Duration::from_millis(100));
    assert!(idle_ms() >= 80, "idle clock advanced: {} ms", idle_ms());

    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: MOUSEEVENTF_MOVE,
                ..Default::default()
            },
        },
    };
    // SAFETY: one valid INPUT with its correct size.
    assert_eq!(unsafe { SendInput(&[input], size_of::<INPUT>() as i32) }, 1);
    pump(Duration::from_millis(10));
    assert!(idle_ms() < 50, "idle reset by input: {} ms", idle_ms());
}

#[test]
fn running_processes_include_this_test() {
    let this = std::env::current_exe().unwrap();
    let this = this.file_name().unwrap().to_str().unwrap();
    let names = platform::running_process_names().unwrap();
    assert!(
        names.iter().any(|name| name == this),
        "{this} not in {names:?}"
    );
    assert!(
        names
            .iter()
            .any(|name| name == "explorer.exe" || name == "csrss.exe")
    );
}

const SEND_TO_VARIABLE: &str = "STRETCH_TEST_SEND_TO";

fn sent_arguments() -> Vec<String> {
    ["long", "-T", "Stretch up!", "-t", "Ωμέγα"]
        .map(String::from)
        .into()
}

/// The second process of the test below: this test binary, started again with the window
/// handle in [`SEND_TO_VARIABLE`]. In a normal run the variable is unset and it does nothing.
#[test]
fn second_process_sends_commands() {
    let Ok(window) = std::env::var(SEND_TO_VARIABLE) else {
        return;
    };
    let window = HWND(window.parse::<isize>().unwrap() as *mut _);
    assert!(platform::send_command(window, &sent_arguments()));
    assert!(platform::send_command(window, &[]));
}

#[test]
fn command_from_another_process_arrives_as_a_signal() {
    let _guard = SIGNAL_WINDOW.lock().unwrap();
    let (signals, received) = signal_window();
    let mut second = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "second_process_sends_commands"])
        .env(SEND_TO_VARIABLE, (signals.window().0 as isize).to_string())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = second.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = second.kill();
            let _ = second.wait();
            panic!("the second process did not finish in time");
        }
        pump(Duration::from_millis(5));
    };
    assert!(status.success());
    let received: Vec<Signal> = received.take().into_iter().map(|(s, _)| s).collect();
    assert_eq!(
        received,
        [
            Signal::Command(sent_arguments()),
            Signal::Command(Vec::new())
        ]
    );
}

#[test]
fn a_signal_during_the_handler_waits_for_it_instead_of_reentering() {
    let _guard = SIGNAL_WINDOW.lock().unwrap();
    let window = Rc::new(std::cell::Cell::new(HWND::default()));
    let order = Rc::new(RefCell::new(Vec::new()));
    let (handler_window, handler_order) = (window.clone(), order.clone());
    let signals = SignalWindow::new(move |signal| {
        handler_order.borrow_mut().push(format!("start {signal:?}"));
        if signal == Signal::Lock {
            // A same-thread send runs the window procedure at once, inside this handler.
            // SAFETY: the window is live on this thread; the parameters carry no pointers.
            unsafe {
                SendMessageW(
                    handler_window.get(),
                    WM_WTSSESSION_CHANGE,
                    Some(WPARAM(WTS_SESSION_UNLOCK as usize)),
                    Some(LPARAM(0)),
                )
            };
        }
        handler_order.borrow_mut().push(format!("end {signal:?}"));
    })
    .unwrap();
    window.set(signals.window());
    // SAFETY: as above.
    unsafe {
        SendMessageW(
            signals.window(),
            WM_WTSSESSION_CHANGE,
            Some(WPARAM(WTS_SESSION_LOCK as usize)),
            Some(LPARAM(0)),
        )
    };
    assert_eq!(
        *order.borrow(),
        ["start Lock", "end Lock", "start Unlock", "end Unlock"]
    );
}

#[test]
fn autostart_entry_is_written_read_and_removed() {
    let name = format!("EbbRiseTest{}", std::process::id());
    platform::set_autostart(&name, Some(r#""C:\stretch.exe""#)).unwrap();
    assert_eq!(
        platform::autostart_command(&name).as_deref(),
        Some(r#""C:\stretch.exe""#)
    );
    platform::set_autostart(&name, None).unwrap();
    assert_eq!(platform::autostart_command(&name), None);
    // Removing an entry that is not there is not an error.
    platform::set_autostart(&name, None).unwrap();
}
