//! Container apps from the fixed catalogue. Nothing else can be started, and the flags are fixed:
//! no privileged mode, no host network, no docker socket, published on loopback only.

use xp_core::{Error, Result, validate};
use xp_rpc::{DockerAction, DockerContainer, DockerRequest, DockerResponse, docker_app};
use xp_webserver::Command;

use crate::handler::AgentHandler;
use crate::ops::tail;

fn name(app: &str) -> Result<String> {
    docker_app(app).ok_or_else(|| Error::not_found(format!("app '{app}'")))?;
    Ok(format!("xp-app-{app}"))
}

/// `127.0.0.1:3101->3001/tcp, :::3101->...` into the host port.
fn host_port(ports: &str) -> Option<u16> {
    let (_, rest) = ports.split_once("127.0.0.1:")?;
    rest.split("->").next()?.parse().ok()
}

fn parse_ps(out: &str) -> Vec<DockerContainer> {
    out.lines()
        .filter_map(|l| {
            let mut p = l.split('\t');
            let app = p.next()?.trim();
            (!app.is_empty()).then(|| DockerContainer {
                app: app.to_string(),
                state: p.next().unwrap_or_default().to_string(),
                status: p.next().unwrap_or_default().to_string(),
                host_port: p.next().and_then(host_port),
            })
        })
        .collect()
}

impl AgentHandler {
    pub(crate) async fn docker(&self, req: DockerRequest) -> Result<DockerResponse> {
        match req {
            DockerRequest::Status => {
                let version = self.runner.run(&Command::new("docker", &["version", "--format", "{{.Server.Version}}"])).await?;
                if !version.success {
                    return Ok(DockerResponse::Status { available: self.dry_run, containers: Vec::new() });
                }
                let ps = self
                    .runner
                    .run(&Command::new(
                        "docker",
                        &["ps", "-a", "--filter", "label=xp.app", "--format", "{{.Label \"xp.app\"}}\t{{.State}}\t{{.Status}}\t{{.Ports}}"],
                    ))
                    .await?;
                Ok(DockerResponse::Status { available: true, containers: parse_ps(&ps.stdout) })
            }
            DockerRequest::Run { app, host_port } => {
                let container = name(&app)?;
                let def = docker_app(&app).ok_or_else(|| Error::not_found("app"))?;
                if host_port < 1024 {
                    return Err(Error::invalid("the host port must be 1024 or higher"));
                }
                validate::port(host_port)?;
                self.run_ok(Command::new("docker", &["pull", def.image]).timeout(1200)).await?;
                let mut args: Vec<String> = [
                    "run",
                    "-d",
                    "--name",
                    &container,
                    "--label",
                    &format!("xp.app={app}"),
                    "--restart",
                    "unless-stopped",
                    "--security-opt",
                    "no-new-privileges",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect();
                args.extend(["-p".into(), format!("127.0.0.1:{host_port}:{}", def.container_port)]);
                if let Some(path) = def.data_path {
                    args.extend(["-v".into(), format!("xp-{app}-data:{path}")]);
                }
                args.push(def.image.into());
                let out = self.runner.run(&Command::with_args("docker", args).timeout(300)).await?;
                if !out.success {
                    return Err(Error::Unavailable(format!("docker run failed: {}", tail(&out.combined(), 500))));
                }
                Ok(DockerResponse::Done)
            }
            DockerRequest::Control { app, action } => {
                let container = name(&app)?;
                let verb = match action {
                    DockerAction::Start => "start",
                    DockerAction::Stop => "stop",
                    DockerAction::Restart => "restart",
                };
                self.run_ok(Command::new("docker", &[verb, &container]).timeout(120)).await?;
                Ok(DockerResponse::Done)
            }
            DockerRequest::Remove { app, purge } => {
                let container = name(&app)?;
                self.run_ok(Command::new("docker", &["rm", "-f", &container])).await?;
                if purge {
                    // a volume that never existed is not an error
                    let _ = self.runner.run(&Command::new("docker", &["volume", "rm", &format!("xp-{app}-data")])).await?;
                }
                Ok(DockerResponse::Done)
            }
            DockerRequest::Logs { app, lines } => {
                let container = name(&app)?;
                let out =
                    self.runner.run(&Command::new("docker", &["logs", "--tail", &lines.clamp(1, 2000).to_string(), &container])).await?;
                Ok(DockerResponse::Logs { text: out.combined() })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ps_output_is_parsed_with_the_loopback_port() {
        let out = "uptime-kuma\trunning\tUp 3 hours\t127.0.0.1:3101->3001/tcp\nn8n\texited\tExited (0) 2 days ago\t\n";
        let c = parse_ps(out);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].host_port, c[0].state.as_str()), (Some(3101), "running"));
        assert_eq!(c[1].host_port, None);
    }
}
