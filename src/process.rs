use async_channel::Sender;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug)]
pub enum ProcessEvent {
    Line {
        stream: StreamKind,
        text: String,
    },
    Finished {
        code: Option<i32>,
        cancelled: bool,
        stdout: String,
    },
}

#[derive(Clone)]
struct LogSink(Arc<Mutex<Option<File>>>);

impl LogSink {
    fn open(path: Option<PathBuf>) -> Self {
        let file = path.and_then(|p| {
            if let Some(parent) = p.parent() {
                let _ = fs::create_dir_all(parent);
            }
            OpenOptions::new().create(true).append(true).open(p).ok()
        });
        Self(Arc::new(Mutex::new(file)))
    }
    fn write(&self, text: &str) {
        if let Ok(mut guard) = self.0.lock()
            && let Some(file) = guard.as_mut()
        {
            let _ = writeln!(file, "{text}");
        }
    }
}

pub struct ChildControl {
    cancelled: Arc<AtomicBool>,
    #[cfg(unix)]
    pgid: i32,
    #[cfg(windows)]
    job: isize,
}

impl ChildControl {
    pub fn stop(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        {
            let pgid = self.pgid;
            unsafe {
                libc::kill(-pgid, libc::SIGTERM);
            }
            thread::spawn(move || {
                thread::sleep(std::time::Duration::from_millis(900));
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            });
        }
        #[cfg(windows)]
        {
            unsafe {
                windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job as _, 1);
            }
        }
    }

    fn kill_now(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        unsafe {
            libc::kill(-self.pgid, libc::SIGKILL);
        }
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job as _, 1);
        }
    }
}

impl Drop for ChildControl {
    fn drop(&mut self) {
        self.kill_now();
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.job as _);
        }
    }
}

fn read_stdout(stdout: ChildStdout, tx: Sender<ProcessEvent>, log: LogSink) -> String {
    let mut collected = String::new();
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&buf)
                    .trim_end_matches(['\r', '\n'])
                    .to_string();
                log.write(&text);
                collected.push_str(&text);
                collected.push('\n');
                if tx
                    .send_blocking(ProcessEvent::Line {
                        stream: StreamKind::Stdout,
                        text,
                    })
                    .is_err()
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    collected
}

fn read_stderr(stderr: ChildStderr, tx: Sender<ProcessEvent>, log: LogSink) {
    let mut reader = BufReader::new(stderr);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&buf)
                    .trim_end_matches(['\r', '\n'])
                    .to_string();
                log.write(&text);
                if tx
                    .send_blocking(ProcessEvent::Line {
                        stream: StreamKind::Stderr,
                        text,
                    })
                    .is_err()
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

pub fn spawn_streaming(
    program: &Path,
    args: &[String],
    cwd: &Path,
    tx: Sender<ProcessEvent>,
    log_path: Option<PathBuf>,
) -> Result<Arc<ChildControl>, String> {
    if !program.is_file() {
        return Err(format!("Missing program: {}", program.display()));
    }
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0)
            .env("BASALT_FORGE_PARENT", std::process::id().to_string());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut attempts = 0;
    let mut child = loop {
        match cmd.spawn() {
            Ok(child) => break child,
            Err(error)
                if attempts < 8 && error.kind() == std::io::ErrorKind::ExecutableFileBusy =>
            {
                attempts += 1;
                thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(error) => {
                return Err(format!("Could not start {}: {error}", program.display()));
            }
        }
    };
    #[cfg(unix)]
    let pid = child.id();

    #[cfg(windows)]
    let job = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                let _ = child.kill();
                return Err("Could not create a Windows job object.".into());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                windows_sys::Win32::Foundation::CloseHandle(job);
                let _ = child.kill();
                return Err("Could not configure the Windows job object.".into());
            }
            if AssignProcessToJobObject(job, child.as_raw_handle() as _) == 0 {
                windows_sys::Win32::Foundation::CloseHandle(job);
                let _ = child.kill();
                return Err("Could not assign the optimizer to a Windows job object.".into());
            }
            job as isize
        }
    };

    let stdout = child
        .stdout
        .take()
        .ok_or("Could not read optimizer stdout.")?;
    let stderr = child
        .stderr
        .take()
        .ok_or("Could not read optimizer stderr.")?;
    let cancelled = Arc::new(AtomicBool::new(false));
    let log = LogSink::open(log_path);

    let control = Arc::new(ChildControl {
        cancelled: cancelled.clone(),
        #[cfg(unix)]
        pgid: pid as i32,
        #[cfg(windows)]
        job,
    });

    let tx_out = tx.clone();
    let log_out = log.clone();
    let out_handle = thread::spawn(move || read_stdout(stdout, tx_out, log_out));
    let tx_err = tx.clone();
    let log_err = log.clone();
    let err_handle = thread::spawn(move || read_stderr(stderr, tx_err, log_err));

    thread::spawn(move || {
        let status = child.wait();
        let stdout_text = out_handle.join().unwrap_or_default();
        let _ = err_handle.join();
        let code = status.ok().and_then(|s| s.code());
        let _ = tx.send_blocking(ProcessEvent::Finished {
            code,
            cancelled: cancelled.load(Ordering::SeqCst),
            stdout: stdout_text,
        });
    });

    Ok(control)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let base = std::env::temp_dir().join(format!(
                "basalt-forge-process-{name}-{}-{stamp}",
                std::process::id()
            ));
            fs::create_dir_all(&base).unwrap();
            Self(base)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn script(path: &Path, content: &str) {
        fs::write(path, content).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    fn wait_for(
        rx: &async_channel::Receiver<ProcessEvent>,
        secs: u64,
        mut done: impl FnMut(&ProcessEvent) -> bool,
    ) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            match rx.try_recv() {
                Ok(event) => {
                    if done(&event) {
                        return true;
                    }
                }
                Err(async_channel::TryRecvError::Empty) => {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(async_channel::TryRecvError::Closed) => return false,
            }
        }
        false
    }

    #[test]
    fn streaming_keeps_arguments_separate_and_saves_log() {
        let temp = Temp::new("stream");
        let path = temp.path().join("stream.sh");
        script(
            &path,
            r#"#!/usr/bin/env bash
echo "arg1=$1"
echo "[t001] OK tg=83.5 pp=1250.0 ctx=131072 (17s)" >&2
echo "arg2=$2"
exit 0
"#,
        );
        let (tx, rx) = async_channel::unbounded();
        let log_path = temp.path().join("forge-output.log");
        let control = spawn_streaming(
            &path,
            &["hello world".into(), "--flag".into()],
            temp.path(),
            tx,
            Some(log_path.clone()),
        )
        .unwrap();
        let mut stdout_lines = Vec::new();
        let mut stderr_lines = Vec::new();
        let mut finished = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && finished.is_none() {
            match rx.try_recv() {
                Ok(ProcessEvent::Line { stream, text }) => match stream {
                    StreamKind::Stdout => stdout_lines.push(text),
                    StreamKind::Stderr => stderr_lines.push(text),
                },
                Ok(ProcessEvent::Finished {
                    code,
                    cancelled,
                    stdout,
                }) => finished = Some((code, cancelled, stdout)),
                Err(async_channel::TryRecvError::Empty) => {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(async_channel::TryRecvError::Closed) => break,
            }
        }
        let (code, cancelled, stdout) = finished.expect("run should finish");
        assert_eq!(code, Some(0));
        assert!(!cancelled);
        assert_eq!(stdout_lines, vec!["arg1=hello world", "arg2=--flag"]);
        assert_eq!(
            stderr_lines,
            vec!["[t001] OK tg=83.5 pp=1250.0 ctx=131072 (17s)"]
        );
        assert!(stdout.contains("arg1=hello world"));
        let log = fs::read_to_string(&log_path).unwrap();
        assert!(log.contains("arg1=hello world"));
        assert!(log.contains("arg2=--flag"));
        assert!(log.contains("[t001] OK tg=83.5 pp=1250.0 ctx=131072 (17s)"));
        drop(control);
    }

    #[test]
    fn stop_kills_the_process_group() {
        let temp = Temp::new("stop");
        let path = temp.path().join("slow.sh");
        script(
            &path,
            r#"#!/usr/bin/env bash
trap '' TERM
echo $$ > "$1"
echo "started"
sleep 30
"#,
        );
        let pid_file = temp.path().join("child.pid");
        let (tx, rx) = async_channel::unbounded();
        let control = spawn_streaming(
            &path,
            &[pid_file.to_string_lossy().into_owned()],
            temp.path(),
            tx,
            None,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !pid_file.is_file() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        let pid: i32 = fs::read_to_string(&pid_file)
            .expect("pid file")
            .trim()
            .parse()
            .unwrap();
        assert!(unsafe { libc::kill(pid, 0) } == 0);
        control.stop();
        assert!(wait_for(&rx, 4, |event| matches!(
            event,
            ProcessEvent::Finished {
                cancelled: true,
                ..
            }
        )));
        let deadline = Instant::now() + Duration::from_secs(2);
        while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "child should be gone");
    }

    #[test]
    fn dropping_the_control_kills_the_child() {
        let temp = Temp::new("drop");
        let path = temp.path().join("forever.sh");
        script(
            &path,
            r#"#!/usr/bin/env bash
echo $$ > "$1"
sleep 30
"#,
        );
        let pid_file = temp.path().join("child.pid");
        let (tx, rx) = async_channel::unbounded();
        let control = spawn_streaming(
            &path,
            &[pid_file.to_string_lossy().into_owned()],
            temp.path(),
            tx,
            None,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let pid: i32 = loop {
            if let Some(pid) = fs::read_to_string(&pid_file)
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                break pid;
            }
            assert!(Instant::now() < deadline, "child did not write its PID");
            thread::sleep(Duration::from_millis(20));
        };
        assert!(unsafe { libc::kill(pid, 0) } == 0);
        drop(control);
        let deadline = Instant::now() + Duration::from_secs(3);
        while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "child should be gone");
        drop(rx);
    }
}
