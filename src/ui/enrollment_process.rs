use super::qr_code::QrImage;
use std::io::{Read, Write};
use std::process::{Child, ChildStderr, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::thread::JoinHandle;
use zeroize::{Zeroize, Zeroizing};

const CODE_PROMPT: &str = "Enter code from app (-1 to skip):";
const SECRET_PREFIX: &str = "Your new secret key is: ";
const CODE_CONFIRMED: &str = "Code confirmed";
const RECOVERY_HEADER: &str = "Your emergency scratch codes are:";
const MAX_OUTPUT_BYTES: usize = 128 * 1024;

struct ChildErrorOutput(JoinHandle<Zeroizing<Vec<u8>>>);

impl ChildErrorOutput {
    fn capture(stderr: ChildStderr) -> Result<Self, String> {
        thread::Builder::new()
            .name("shamar-setup-errors".to_owned())
            .spawn(move || read_child_error_output(stderr))
            .map(Self)
            .map_err(|_| "Shamar could not read profile setup errors.".to_owned())
    }

    fn finish(self) -> Zeroizing<Vec<u8>> {
        self.0.join().unwrap_or_else(|_| Zeroizing::new(Vec::new()))
    }
}

pub(super) enum Event {
    Ready(QrImage),
    Rejected,
    Finished(Result<SetupResult, String>),
}

pub(super) struct SetupResult {
    pub(super) recovery_codes: Vec<String>,
}

struct SetupOptions {
    id: String,
    name: String,
    browser: String,
    adopt_legacy_data: bool,
}

struct SetupIo<'a> {
    events: &'a mpsc::Sender<Event>,
    inputs: &'a mpsc::Receiver<Input>,
    shared_stdin: &'a Arc<Mutex<Option<ChildStdin>>>,
    cancelled: &'a AtomicBool,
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
    adopt_legacy_data: bool,
    events: mpsc::Sender<Event>,
) -> Controller {
    let (input, inputs) = mpsc::channel();
    let stdin = Arc::new(Mutex::new(None));
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker_stdin = Arc::clone(&stdin);
    let worker_cancelled = Arc::clone(&cancelled);
    thread::spawn(move || {
        let options = SetupOptions {
            id,
            name,
            browser,
            adopt_legacy_data,
        };
        let io = SetupIo {
            events: &events,
            inputs: &inputs,
            shared_stdin: &worker_stdin,
            cancelled: &worker_cancelled,
        };
        let result = run_setup(options, io);
        let _ = events.send(Event::Finished(result));
    });
    Controller {
        input,
        stdin,
        cancelled,
    }
}

fn run_setup(options: SetupOptions, io: SetupIo<'_>) -> Result<SetupResult, String> {
    let SetupOptions {
        id,
        name,
        browser,
        adopt_legacy_data,
    } = options;
    let SetupIo {
        events,
        inputs,
        shared_stdin,
        cancelled,
    } = io;
    if cancelled.load(Ordering::Acquire) {
        return Err("Profile setup was cancelled.".to_owned());
    }
    let mut child = launch_admin(&id, &name, &browser, adopt_legacy_data)?;
    let Some(stderr) = child.stderr.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Shamar could not read profile setup errors.".to_owned());
    };
    let stderr = match ChildErrorOutput::capture(stderr) {
        Ok(stderr) => stderr,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        drop(stderr);
        return Err("Shamar could not start profile setup.".to_owned());
    };
    let Some(stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        drop(stderr);
        return Err("Shamar could not start profile setup.".to_owned());
    };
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
        child_result(&mut child, stderr)?;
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
    let qr = match QrImage::for_authenticator(&secret, &name) {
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
                let marker =
                    match read_until(&mut stdout, &mut output, &[CODE_PROMPT, CODE_CONFIRMED]) {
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
                    child_result(&mut child, stderr)?;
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

fn launch_admin(
    id: &str,
    name: &str,
    browser: &str,
    adopt_legacy_data: bool,
) -> Result<Child, String> {
    let mut command = Command::new("/usr/bin/pkexec");
    command.args([
        "/usr/bin/shamar-admin",
        "add",
        id,
        name,
        "--browser",
        browser,
    ]);
    if adopt_legacy_data {
        command.arg("--adopt-saved-data");
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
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

fn child_result(child: &mut Child, stderr: ChildErrorOutput) -> Result<(), String> {
    let status = child
        .wait()
        .map_err(|_| "Shamar could not finish profile setup.".to_owned())?;
    let error_output = stderr.finish();
    if status.success() {
        Ok(())
    } else {
        Err(child_error_message(&error_output).unwrap_or_else(|| {
            "Profile setup failed. Check the browser installation and Shamar service log."
                .to_owned()
        }))
    }
}

fn read_child_error_output(mut stderr: ChildStderr) -> Zeroizing<Vec<u8>> {
    let mut output = Zeroizing::new(Vec::new());
    let mut buffer = [0_u8; 2048];
    loop {
        match stderr.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                let remaining = MAX_OUTPUT_BYTES.saturating_sub(output.len());
                output.extend_from_slice(&buffer[..count.min(remaining)]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    output
}

fn child_error_message(bytes: &[u8]) -> Option<String> {
    let cleaned = String::from_utf8_lossy(bytes)
        .chars()
        .filter(|character| !character.is_control())
        .collect::<String>();
    let detail = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if detail.is_empty() {
        return None;
    }
    let detail = detail.chars().take(400).collect::<String>();
    Some(format!("Profile setup failed: {detail}"))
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
