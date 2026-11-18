//! Running external programs: real, and a dry-run stand-in for development.

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use xp_core::{Error, Result};

use crate::driver::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    pub fn ok() -> Self {
        Self { success: true, stdout: String::new(), stderr: String::new() }
    }

    pub fn failed(stderr: &str) -> Self {
        Self { success: false, stdout: String::new(), stderr: stderr.into() }
    }

    /// stderr + stdout, trimmed; web servers write validation errors to stderr.
    pub fn combined(&self) -> String {
        format!("{}{}", self.stderr, self.stdout).trim().to_string()
    }
}

#[async_trait]
pub trait CommandRunner: Send + Sync {
    async fn run(&self, cmd: &Command) -> Result<CommandOutput>;
}

/// Executes the program directly (no shell) with a timeout.
pub struct SystemRunner {
    pub timeout: Duration,
}

impl Default for SystemRunner {
    fn default() -> Self {
        Self { timeout: Duration::from_secs(60) }
    }
}

#[async_trait]
impl CommandRunner for SystemRunner {
    async fn run(&self, cmd: &Command) -> Result<CommandOutput> {
        use tokio::io::AsyncWriteExt;
        let mut process = tokio::process::Command::new(&cmd.program);
        process.args(&cmd.args).envs(cmd.env.iter().map(|(k, v)| (k, v))).kill_on_drop(true);
        if let Some(dir) = &cmd.cwd {
            process.current_dir(dir);
        }
        process.stdin(if cmd.stdin.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() });
        process.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        let unavailable = |e: std::io::Error| Error::Unavailable(format!("cannot run `{}`: {e}", cmd.program));
        let mut child = process.spawn().map_err(unavailable)?;
        if let (Some(input), Some(mut stdin)) = (&cmd.stdin, child.stdin.take()) {
            // a program that exits early closes the pipe; its exit status tells the story
            let _ = stdin.write_all(input).await;
            drop(stdin);
        }
        let limit = cmd.timeout_secs.map(Duration::from_secs).unwrap_or(self.timeout);
        let out = tokio::time::timeout(limit, child.wait_with_output())
            .await
            .map_err(|_| Error::Unavailable(format!("`{cmd}` timed out")))?
            .map_err(unavailable)?;
        Ok(CommandOutput {
            success: out.status.success(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

type Script = dyn Fn(&Command) -> CommandOutput + Send + Sync;

/// Records commands instead of running them. Used by `extrapaneld --dry-run`
/// (develop the panel on a machine without nginx) and by tests, which can
/// script failures with [`DryRunRunner::with_script`].
pub struct DryRunRunner {
    log: Mutex<Vec<String>>,
    script: Option<Box<Script>>,
}

impl DryRunRunner {
    pub fn new() -> Self {
        Self { log: Mutex::new(Vec::new()), script: None }
    }

    pub fn with_script(script: impl Fn(&Command) -> CommandOutput + Send + Sync + 'static) -> Self {
        Self { log: Mutex::new(Vec::new()), script: Some(Box::new(script)) }
    }

    /// Commands seen so far, in order.
    pub fn commands(&self) -> Vec<String> {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Default for DryRunRunner {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl CommandRunner for DryRunRunner {
    async fn run(&self, cmd: &Command) -> Result<CommandOutput> {
        tracing::info!(%cmd, "dry-run: not executing");
        self.log.lock().unwrap_or_else(|e| e.into_inner()).push(cmd.to_string());
        Ok(match &self.script {
            Some(f) => f(cmd),
            None => CommandOutput::ok(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dry_run_records_and_can_be_scripted() {
        let r = DryRunRunner::with_script(|c| {
            if c.args.contains(&"-t".to_string()) { CommandOutput::failed("bad config") } else { CommandOutput::ok() }
        });
        assert!(!r.run(&Command::new("nginx", &["-t"])).await.unwrap().success);
        assert!(r.run(&Command::new("nginx", &["-s", "reload"])).await.unwrap().success);
        assert_eq!(r.commands(), ["nginx -t", "nginx -s reload"]);
    }

    #[tokio::test]
    async fn missing_program_is_unavailable_not_a_panic() {
        let err = SystemRunner::default().run(&Command::new("definitely-not-a-real-program-xp", &[])).await.unwrap_err();
        assert!(matches!(err, Error::Unavailable(_)));
    }
}
