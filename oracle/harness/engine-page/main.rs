//! E1 boundary experiment with sealed document and script inputs.
use std::num::NonZeroU64;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use rustix::event::PollFlags;
use web_protocol::{FromPage, ToPage};

#[cfg(feature = "charged")]
mod charged;
#[cfg(feature = "live")]
mod checks;
mod worker;
use worker::Reply;

#[expect(dead_code, reason = "the probe launches pages only")]
#[path = "../../../crates/manganese/src/child.rs"]
mod child;
#[expect(dead_code, reason = "the probe uses the browser wait and cancellation paths only")]
#[path = "../../../crates/manganese/src/interrupt.rs"]
mod interrupt;
mod packet {
    include!(env!("PAGE_PACKET"));
}

type ResultOf<T> = Result<T, Box<dyn std::error::Error>>;

struct Browser {
    worker: child::Worker,
    deadline: Instant,
    next_id: NonZeroU64,
}

impl Browser {
    fn exchange(&mut self, request: ToPage, data: Option<&[u8]>) -> ResultOf<Reply> {
        self.next_id = self.next_id.checked_add(1).ok_or("request ID exhausted")?;
        interrupt::wait(&self.worker, PollFlags::OUT, Some(self.deadline), || false)?;
        packet::send(&self.worker, &request.encode()?, request.attachment_len()?, data)?;
        interrupt::wait(&self.worker, PollFlags::IN, Some(self.deadline), || false)?;
        let mut buffer = [0; web_protocol::MAX_PACKET];
        let (count, fd) = packet::receive(&self.worker, &mut buffer)?;
        let response = FromPage::decode(&buffer[..count])?;
        response.validate_reply(&request)?;
        let data = packet::read_attachment(fd, response.attachment_len()?)?;
        Ok((response, data))
    }

    fn exercise(&mut self) -> ResultOf<()> {
        #[cfg(feature = "requests")]
        self.configure()?;
        let html = b"<!doctype html><meta charset=utf-8><title>local</title><p>first</p>";
        let commit = ToPage::Commit { id: self.next_id, path: "/local".into(), bytes: html.len().try_into()? };
        println!("Commit: sending {} sealed bytes", html.len());
        let result = self.exchange(commit, Some(html))?;
        #[cfg(not(feature = "live"))]
        if !matches!(result, (FromPage::Failed { reason: web_protocol::Failure::Unsupported, .. }, None)) {
            return Err(format!("unexpected Commit reply {:?}", result.0).into());
        }
        println!("Commit: confined LibWeb UTF-8 prescan passed, {:?}", result.0);
        #[cfg(feature = "live")]
        let checked = self.check_document(result);
        #[cfg(not(feature = "live"))]
        let checked = Ok(());
        self.exchange(ToPage::Stop { id: self.next_id }, None)?;
        checked
    }
}

fn run() -> ResultOf<()> {
    #[cfg(feature = "charged")]
    let leaf = charged::budget()?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let worker = child::Worker::spawn(child::Role::Page)?;
    let mut browser = Browser { worker, deadline, next_id: NonZeroU64::MIN };
    let result = browser.exercise();
    if result.is_err() && Instant::now() >= deadline { return result; }
    if let Err(error) = smol::block_on(browser.worker.finish(deadline)) {
        if let Err(request) = result { eprintln!("page request: {request}"); }
        return Err(error.into());
    }
    result?;
    println!("Stop: acknowledged, worker exited successfully");
    #[cfg(feature = "charged")]
    println!("Trial group peak: {} bytes", charged::peak(&leaf)?);
    Ok(())
}

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    if let Some(arg) = arguments.next() {
        if arguments.next().is_some() {
            eprintln!("engine-page: expected at most one argument");
            return ExitCode::from(2);
        }
        if arg == "--page" {
            return if worker::run().is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
        }
        if arg == "--help" || arg == "-h" {
            println!("Usage: engine-page\nRun the trusted, local LibWeb protocol fixture. Ctrl-C stops the worker.");
            return ExitCode::SUCCESS;
        }
        eprintln!("engine-page: unexpected argument. Try --help.");
        return ExitCode::from(2);
    }
    shell_interrupt::run(|| match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("engine-page: {error}");
            ExitCode::FAILURE
        }
    })
}
