use anyhow::Result;
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::Mutex,
};
struct Sink {
    file: File,
    bytes: u64,
}
struct Logger {
    root: PathBuf,
    sink: Mutex<Sink>,
    stderr: bool,
}
impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.level() <= log::max_level()
            && (!m.target().starts_with("wgpu") || m.level() <= log::Level::Warn)
    }
    fn log(&self, r: &log::Record<'_>) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let mut sink = self.sink.lock().unwrap_or_else(|e| e.into_inner());
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let line = format!("{stamp} {} {}: {}\n", r.level(), r.target(), r.args());
        if sink.bytes + line.len() as u64 > 2 * 1024 * 1024 {
            // Close the file before rotating on Windows. Keep at most five files.
            if let Ok(temp) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.root.join("rotate.tmp"))
            {
                sink.file = temp;
                let _ = fs::remove_file(self.root.join("wispy.4.log"));
                for i in (0..4).rev() {
                    let from = self.root.join(if i == 0 {
                        "wispy.log".into()
                    } else {
                        format!("wispy.{i}.log")
                    });
                    let _ = fs::rename(from, self.root.join(format!("wispy.{}.log", i + 1)));
                }
                if let Ok(file) = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.root.join("wispy.log"))
                {
                    sink.file = file;
                    sink.bytes = 0;
                }
                let _ = fs::remove_file(self.root.join("rotate.tmp"));
            }
        }
        if sink.file.write_all(line.as_bytes()).is_ok() {
            sink.bytes += line.len() as u64;
        }
        if self.stderr {
            eprint!("{line}");
        }
    }
    fn flush(&self) {
        let _ = self
            .sink
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .file
            .flush();
    }
}
pub fn init(root: PathBuf, stderr: bool, level: &str) -> Result<()> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("wispy.log"))?;
    let bytes = file.metadata()?.len();
    log::set_boxed_logger(Box::new(Logger {
        root,
        sink: Mutex::new(Sink { file, bytes }),
        stderr,
    }))
    .map_err(|e| anyhow::anyhow!("logger: {e}"))?;
    set_level(level);
    Ok(())
}
pub fn set_level(level: &str) {
    log::set_max_level(level.parse().unwrap_or(log::LevelFilter::Info));
}
