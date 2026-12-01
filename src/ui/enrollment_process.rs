use super::qr_code::QrImage;
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use zeroize::{Zeroize, Zeroizing};

const CODE_PROMPT: &str = "Enter code from app (-1 to skip):";
const SECRET_PREFIX: &str = "Your new secret key is: ";
const CODE_CONFIRMED: &str = "Code confirmed";
const RECOVERY_HEADER: &str = "Your emergency scratch codes are:";
const MAX_OUTPUT_BYTES: usize = 128 * 1024;

pub(super) enum Event {
    Ready(QrImage),
    Rejected,
    Finished(Result<SetupResult, String>),
}

pub(super) struct SetupResult {
    pub(super) recovery_codes: Vec<String>,
}

enum Input {
    Code(Zeroizing<String>),
    Cancel,
}

pub(super) struct Controller {
    input: mpsc::Sender<Input>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    cancelled: Arc<AtomicBool>,
}

impl Controller {
    pub(super) fn submit(&self, code: Zeroizing<String>) -> Result<(), String> {
        self.input
            .send(Input::Code(code))
            .map_err(|_| "Profile setup has stopped.".to_owned())
    }

    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        let _ = self.input.send(Input::Cancel);
        if let Ok(mut stdin) = self.stdin.lock() {
            stdin.take();
        }
    }
}

pub(super) fn start(
    id: String,
    name: String,
    browser: String,
    events: mpsc::Sender<Event>,
) -> Controller {
    let (input, inputs) = mpsc::channel();
    let stdin = Arc::new(Mutex::new(None));
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker_stdin = Arc::clone(&stdin);
    let worker_cancelled = Arc::clone(&cancelled);
    thread::spawn(move || {
        let result = run_setup(
            &id,
            &name,
            &browser,
            &events,
            &inputs,
            &worker_stdin,
            &worker_cancelled,
        );
        let _ = events.send(Event::Finished(result));
    });
    Controller {
        input,
        stdin,
        cancelled,
    }
}

fn run_setup(
    id: &str,
    name: &str,
    browser: &str,
    events: &mpsc::Sender<Event>,
    inputs: &mpsc::Receiver<Input>,
    shared_stdin: &Arc<Mutex<Option<ChildStdin>>>,
    cancelled: &AtomicBool,
) -> Result<SetupResult, String> {
    if cancelled.load(Ordering::Acquire) {
        return Err("Profile setup was cancelled.".to_owned());
    }
    let mut child = launch_admin(id, name, browser)?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Shamar could not start profile setup.".to_owned())?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Shamar could not start profile setup.".to_owned())?;
    if let Ok(mut shared) = shared_stdin.lock() {
        *shared = Some(stdin);
    } else {
        return Err("Shamar could not start profile setup.".to_owned());
    }
    if cancelled.load(Ordering::Acquire) {
        drop_shared_stdin(shared_stdin);
    }

    let mut output = Zeroizing::new(Vec::new());
    let prompt_ready = match read_until(&mut stdout, &mut output, &[CODE_PROMPT]) {
        Ok(prompt_ready) => prompt_ready,
        Err(error) => {
            fail_child(&mut child, &mut stdout, shared_stdin);
            return Err(error);
        }
    };
    if !prompt_ready {
        drop_shared_stdin(shared_stdin);
        let _ = child.wait();
        return Err(if cancelled.load(Ordering::Acquire) {
            "Profile setup was cancelled.".to_owned()
        } else {
            "Profile setup stopped before the scan code was ready.".to_owned()
        });
    }
    let secret = match secret_from_output(&output) {
        Ok(secret) => secret,
        Err(error) => {
            output.zeroize();
            fail_child(&mut child, &mut stdout, shared_stdin);
            return Err(error);
        }
    };
    output.zeroize();
    let qr = match QrImage::for_authenticator(&secret, name) {
        Ok(qr) => qr,
        Err(error) => {
            fail_child(&mut child, &mut stdout, shared_stdin);
            return Err(error);
        }
    };
    drop(secret);
    if events.send(Event::Ready(qr)).is_err() {
        drop_shared_stdin(shared_stdin);
        let _ = child.wait();
        return Err("Profile setup was closed.".to_owned());
    }

    loop {
        match inputs.recv() {
            Ok(Input::Code(code)) => {
                match write_code(shared_stdin, &code) {
                    Ok(true) => {}
                    Ok(false) => {
                        fail_child(&mut child, &mut stdout, shared_stdin);
                        return Err("Profile setup stopped. Try again.".to_owned());
                    }
                    Err(error) => {
                        fail_child(&mut child, &mut stdout, shared_stdin);
                        return Err(error);
                    }
                }
                let mut output = Zeroizing::new(Vec::new());
                let marker = match read_until(
                    &mut stdout,
                    &mut output,
                    &[CODE_PROMPT, CODE_CONFIRMED],
                ) {
                    Ok(marker) => marker,
                    Err(error) => {
                        fail_child(&mut child, &mut stdout, shared_stdin);
                        return Err(error);
                    }
                };
                if !marker {
                    let _ = child.wait();
                    return Err("Profile setup stopped. Try again.".to_owned());
                }
                if output.ends_with(CODE_CONFIRMED.as_bytes()) {
                    output.zeroize();
                    drop_shared_stdin(shared_stdin);
                    let mut remaining = Zeroizing::new(Vec::new());
                    read_to_end_limited(&mut stdout, &mut remaining)?;
                    child_result(&mut child)?;
                    let recovery_codes = recovery_codes(&remaining);
                    remaining.zeroize();
                    return Ok(SetupResult { recovery_codes });
                }
                output.zeroize();
                let _ = events.send(Event::Rejected);
            }
            Ok(Input::Cancel) | Err(_) => {
                drop_shared_stdin(shared_stdin);
                let mut remaining = Zeroizing::new(Vec::new());
                let _ = read_to_end_limited(&mut stdout, &mut remaining);
                remaining.zeroize();
                let _ = child.wait();
                return Err("Profile setup was cancelled.".to_owned());
            }
        }
    }
}

fn fail_child(child: &mut Child, stdout: &mut impl Read, stdin: &Arc<Mutex<Option<ChildStdin>>>) {
    drop_shared_stdin(stdin);
    let mut remaining = Zeroizing::new(Vec::new());
    let _ = read_to_end_limited(stdout, &mut remaining);
    remaining.zeroize();
    let _ = child.wait();
}

fn launch_admin(id: &str, name: &str, browser: &str) -> Result<Child, String> {
    Command::new("/usr/bin/pkexec")
        .args([
            "/usr/bin/shamar-admin",
            "add",
            id,
            name,
            "--browser",
            browser,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Shamar could not open the administrator prompt.".to_owned())
}

fn read_until(
    stdout: &mut impl Read,
    output: &mut Vec<u8>,
    markers: &[&str],
) -> Result<bool, String> {
    let mut byte = [0_u8; 1];
    loop {
        match stdout.read(&mut byte) {
            Ok(0) => return Ok(false),
            Ok(_) => {
                output.push(byte[0]);
                if output.len() > MAX_OUTPUT_BYTES {
                    output.zeroize();
                    return Err("Profile setup returned too much output.".to_owned());
                }
                if markers
                    .iter()
                    .any(|marker| output.ends_with(marker.as_bytes()))
                {
                    return Ok(true);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("Shamar could not read profile setup.".to_owned()),
        }
    }
}

fn read_to_end_limited(stdout: &mut impl Read, output: &mut Vec<u8>) -> Result<(), String> {
    let mut buffer = [0_u8; 1024];
    loop {
        let count = stdout
            .read(&mut buffer)
            .map_err(|_| "Shamar could not finish profile setup.".to_owned())?;
        if count == 0 {
            return Ok(());
        }
        if output.len() + count > MAX_OUTPUT_BYTES {
            output.zeroize();
            return Err("Profile setup returned too much output.".to_owned());
        }
        output.extend_from_slice(&buffer[..count]);
    }
}

fn secret_from_output(output: &[u8]) -> Result<Zeroizing<String>, String> {
    let output = Zeroizing::new(String::from_utf8_lossy(output).into_owned());
    output
        .lines()
        .find_map(|line| line.strip_prefix(SECRET_PREFIX))
        .map(|secret| Zeroizing::new(secret.trim().to_owned()))
        .filter(|secret| {
            !secret.is_empty()
                && secret
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        })
        .ok_or_else(|| "Shamar could not prepare the scan code.".to_owned())
}

fn write_code(stdin: &Arc<Mutex<Option<ChildStdin>>>, code: &str) -> Result<bool, String> {
    let Ok(mut input) = stdin.lock() else {
        return Err("Shamar could not send the code.".to_owned());
    };
    let Some(input) = input.as_mut() else {
        return Ok(false);
    };
    input
        .write_all(code.as_bytes())
        .and_then(|()| input.write_all(b"\n"))
        .and_then(|()| input.flush())
        .map_err(|_| "Shamar could not send the code.".to_owned())?;
    Ok(true)
}

fn drop_shared_stdin(stdin: &Arc<Mutex<Option<ChildStdin>>>) {
    if let Ok(mut input) = stdin.lock() {
        input.take();
    }
}

fn child_result(child: &mut Child) -> Result<(), String> {
    let status = child
        .wait()
        .map_err(|_| "Shamar could not finish profile setup.".to_owned())?;
    if status.success() {
        Ok(())
    } else {
        Err("Shamar could not add this profile. Check the browser choice and try again.".to_owned())
    }
}

fn recovery_codes(output: &[u8]) -> Vec<String> {
    let output = Zeroizing::new(String::from_utf8_lossy(output).into_owned());
    let Some((_, codes)) = output.split_once(RECOVERY_HEADER) else {
        return Vec::new();
    };
    codes
        .lines()
        .map(str::trim)
        .filter(|code| code.len() == 8 && code.bytes().all(|byte| byte.is_ascii_digit()))
        .map(str::to_owned)
        .take(10)
        .collect()
}

#[cfg(test)]
#[path = "../../tests/unit/enrollment_process.rs"]
mod tests;
