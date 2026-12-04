use std::io::{Error as IoError, ErrorKind};

use libssh_rs::{Error as SshError, Session};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Error as JsonError;

use crate::exec::{Exec, ExecError};
use crate::luna::{Luna, LunaError, LunaOptions, Subscription};
use crate::session::SessionError;

impl Luna for Session {
    fn call_with<P, R>(&self, uri: &str, payload: P, options: LunaOptions) -> Result<R, LunaError>
    where
        P: Sized + Serialize,
        R: DeserializeOwned,
    {
        let payload_str = serde_json::to_string(&payload)?;
        let command = command_line(options, "-n 1", uri, &payload_str);

        let output = self
            .exec_timeout(&command, options.timeout)
            .map_err(|e| match e {
                ExecError::Timeout { after, .. } => LunaError::Timeout {
                    uri: uri.to_string(),
                    after,
                },
                ExecError::Ssh(e) => LunaError::Session(e.into()),
            })?;

        if !output.success() {
            // Keep NotAvailable for the case it was always meant for: it
            // failed and said nothing at all about why.
            if output.complaint() == "no output" {
                return Err(LunaError::NotAvailable);
            }
            return Err(LunaError::Command {
                exit_code: output.exit_code,
                stdout: output.stdout,
                stderr: output.stderr,
            });
        }

        // Some builds print a warning line before the reply, so take the last
        // line that looks like one rather than all of stdout.
        let reply = output
            .stdout
            .lines()
            .map(str::trim)
            .rfind(|l| l.starts_with('{'))
            .unwrap_or("");

        parse_reply(uri, reply)
    }

    fn subscribe_with<P>(
        &self,
        uri: &str,
        payload: P,
        options: LunaOptions,
    ) -> Result<Subscription, LunaError>
    where
        P: Sized + Serialize,
    {
        let ch = self.new_channel()?;
        ch.open_session()?;
        let payload_str = serde_json::to_string(&payload)?;
        ch.request_exec(&command_line(options, "-i", uri, &payload_str))?;
        Ok(Subscription {
            ch,
            buffer: Vec::new(),
        })
    }
}

/// The command line for one luna call.
///
/// `luna-send-pub` prints nothing, and still exits 0, when its stdin is a pipe
/// already at EOF, which is what an ssh exec channel hands it. So it is given
/// `/dev/null`, which it does answer on.
fn command_line(options: LunaOptions, flag: &str, uri: &str, payload: &str) -> String {
    format!(
        "{} {flag} {} {} </dev/null",
        options.program(),
        snailquote::escape(uri),
        snailquote::escape(payload)
    )
}

fn parse_reply<R: DeserializeOwned>(uri: &str, reply: &str) -> Result<R, LunaError> {
    if reply.is_empty() {
        return Err(LunaError::NoReply {
            uri: uri.to_string(),
        });
    }
    serde_json::from_str(reply).map_err(|e| LunaError::Reply {
        said: reply.to_string(),
        why: e.to_string(),
    })
}

impl From<SshError> for LunaError {
    fn from(value: SshError) -> Self {
        Self::Session(value.into())
    }
}

impl From<SessionError> for LunaError {
    fn from(value: SessionError) -> Self {
        Self::Session(value)
    }
}

impl From<JsonError> for LunaError {
    fn from(value: JsonError) -> Self {
        Self::Io(IoError::new(
            ErrorKind::InvalidData,
            format!("Invalid JSON: {value:?}"),
        ))
    }
}

impl From<IoError> for LunaError {
    fn from(value: IoError) -> Self {
        Self::Io(value)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::{command_line, parse_reply};
    use crate::luna::{LunaError, LunaOptions};

    #[test]
    fn a_call_reads_stdin_from_dev_null() {
        let c = command_line(LunaOptions::new(), "-n 1", "luna://a/b", "{}");
        assert!(c.starts_with("luna-send-pub -n 1 "), "{c}");
        assert!(c.ends_with(" </dev/null"), "{c}");
        let c = command_line(
            LunaOptions::private(),
            "-i",
            "luna://a/b",
            "{\"x\":\"it's\"}",
        );
        assert!(c.starts_with("luna-send -i "), "{c}");
        assert!(c.ends_with(" </dev/null"), "{c}");
    }

    #[test]
    fn an_empty_reply_is_its_own_error() {
        let e = parse_reply::<Value>("luna://a/b", "").unwrap_err();
        assert!(matches!(e, LunaError::NoReply { .. }));
        assert!(e.to_string().contains("luna://a/b"));
    }

    #[test]
    fn a_bad_reply_is_still_a_reply_error() {
        let e = parse_reply::<Value>("luna://a/b", "{oops").unwrap_err();
        assert!(matches!(e, LunaError::Reply { .. }));
        assert!(parse_reply::<Value>("luna://a/b", "{}").is_ok());
    }
}
