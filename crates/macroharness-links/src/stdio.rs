//! The link to macroscope: one client on the harness's stdin and stdout,
//! which is also its lifetime. When stdin closes (the window closed, the app
//! quit or crashed), or stdout can no longer be written, the harness stops:
//! every session ends, and `serve` returns once every instance is gone.
//! The hub it runs can share (`net::Sharing`), when this client asks.

use std::io::{Read, Write};
use std::thread;

use crate::hub::{ClientHandle, Hub, Settings};
use crate::net::Sharing;
use macroharness_process::{read_lines, Spawner};

/// serve one client on `input` and `output` until `input` closes
pub fn serve(
    settings: Settings,
    spawner: Box<dyn Spawner>,
    input: impl Read + Send + 'static,
    output: impl Write + Send + 'static,
) {
    let (hub, handle) = Hub::new(settings, spawner);
    let hub = hub.with_network(Box::new(Sharing::new(handle.clone())));
    let ClientHandle {
        input: client,
        output: lines,
    } = handle.connect_stdio();

    let on_broken = handle.clone();
    let writer = thread::spawn(move || {
        let mut output = output;
        for out in lines {
            if writeln!(output, "{}", out.to_line())
                .and_then(|()| output.flush())
                .is_err()
            {
                // nobody is reading: the link is gone
                on_broken.shutdown();
                break;
            }
        }
    });
    let on_eof = handle.clone();
    thread::spawn(move || {
        read_lines(input, |line| client.send_line(line));
        on_eof.shutdown();
    });

    hub.run();
    // the hub's end dropped the client's sender: the writer drains and ends
    let _ = writer.join();
}

#[cfg(test)]
mod tests {
    use super::*;
    use macroharness_process::ProcessSpawner;
    use std::sync::{Arc, Mutex};

    /// a `Write` the test can read back
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct Broken;

    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn serves_until_input_closes() {
        let root = tempfile::tempdir().unwrap();
        let out = Captured::default();
        let input =
            b"{\"type\":\"ping\",\"req\":\"r1\"}\n\n{\"type\":\"list\"}\nnot json\n".to_vec();
        let mut settings = Settings::new(root.path());
        // never the user's own state or config (the usage figures, `pacing.json`)
        settings.state_dir = root.path().join("state");
        settings.user_config = root.path().join("no-user-config");
        // and no automatic archive or sweep (they'd run the installed MICA)
        settings.auto_archive = false;
        settings.archive_keep_days = 0;
        serve(
            settings,
            Box::new(ProcessSpawner),
            std::io::Cursor::new(input),
            out.clone(),
        );

        let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        // the last values a client is told at connect (the pacing, the
        // accounts' figures, the sidebar's tree) aside
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| {
                !line.starts_with(r#"{"type":"pacing""#)
                    && !line.starts_with(r#"{"type":"claude-accounts""#)
                    && !line.starts_with(r#"{"type":"nav-"#)
            })
            .collect();
        assert_eq!(lines.len(), 4, "{text}");
        assert!(
            lines[0].starts_with(r#"{"type":"hello","protocol":1,"#),
            "{}",
            lines[0]
        );
        assert_eq!(lines[1], r#"{"type":"pong","req":"r1"}"#);
        assert_eq!(lines[2], r#"{"type":"sessions","sessions":[]}"#);
        assert!(
            lines[3].starts_with(r#"{"type":"error","message":"not a JSON line"#),
            "{}",
            lines[3]
        );
    }

    #[test]
    fn stops_when_output_breaks() {
        let root = tempfile::tempdir().unwrap();
        // the input never closes: only the broken output can stop it
        let (_keep_open, reader) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut settings = Settings::new(root.path());
        // no automatic archive or sweep (they'd run the installed MICA)
        settings.auto_archive = false;
        settings.archive_keep_days = 0;
        serve(
            settings,
            Box::new(ProcessSpawner),
            reader,
            Broken,
        );
    }
}
