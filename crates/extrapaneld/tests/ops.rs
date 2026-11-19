//! Host operations through the agent, with a scripted runner.

use std::sync::{Arc, Mutex};

use extrapaneld::audit::AuditLog;
use extrapaneld::handler::AgentHandler;
use xp_rpc::*;
use xp_webserver::{Command, CommandOutput, DryRunRunner, Layout};

type Inputs = Arc<Mutex<Vec<String>>>;

fn setup(
    script: impl Fn(&Command) -> CommandOutput + Send + Sync + 'static,
) -> (tempfile::TempDir, AgentHandler, Arc<DryRunRunner>, Inputs) {
    let dir = tempfile::tempdir().unwrap();
    let inputs: Inputs = Arc::default();
    let seen = inputs.clone();
    let runner = Arc::new(DryRunRunner::with_script(move |c| {
        if let Some(i) = &c.stdin {
            seen.lock().unwrap().push(String::from_utf8_lossy(i).into_owned());
        }
        script(c)
    }));
    let h = AgentHandler::new(Layout::under(dir.path()), runner.clone(), false, AuditLog::new(dir.path().join("audit.log")));
    (dir, h, runner, inputs)
}

async fn call(h: &AgentHandler, req: Request) -> Response {
    h.handle(&Peer { uid: Some(1000), pid: Some(1) }, req).await
}

fn is_err(r: &Response) -> bool {
    matches!(r, Response::Error(_))
}

#[tokio::test]
async fn database_password_goes_on_stdin_never_in_arguments() {
    let (_d, h, runner, inputs) = setup(|_| CommandOutput::ok());
    let req =
        DbRequest::Create { engine: DbEngine::Mysql, name: "shop".into(), user: "shop_u".into(), password: "S3cret-Pass.word1".into() };
    assert!(matches!(call(&h, Request::Database(req)).await, Response::Database(DbResponse::Done)));
    assert!(runner.commands().iter().all(|c| !c.contains("S3cret")), "{:?}", runner.commands());
    let sql = inputs.lock().unwrap().join("\n");
    assert!(sql.contains("CREATE DATABASE `shop`") && sql.contains("IDENTIFIED BY 'S3cret-Pass.word1'"));
    // and the audit log never sees it either
    let log = std::fs::read_to_string(_d.path().join("audit.log")).unwrap();
    assert!(!log.contains("S3cret"));
}

#[tokio::test]
async fn database_input_is_validated_and_system_names_are_protected() {
    let (_d, h, runner, _) = setup(|_| CommandOutput::ok());
    for (name, user, pw) in [
        ("a`b", "u", "S3cret-Pass.word1"),
        ("shop", "u'x", "S3cret-Pass.word1"),
        ("shop", "u", "short"),
        ("mysql", "u", "S3cret-Pass.word1"),
        ("shop", "root", "S3cret-Pass.word1"),
    ] {
        let req = DbRequest::Create { engine: DbEngine::Mysql, name: name.into(), user: user.into(), password: pw.into() };
        assert!(is_err(&call(&h, Request::Database(req)).await), "{name} {user} {pw}");
    }
    let drop = DbRequest::Drop { engine: DbEngine::Postgres, name: "postgres".into(), user: "shop".into() };
    assert!(matches!(call(&h, Request::Database(drop)).await, Response::Error(e) if e.code == "forbidden"));
    assert!(runner.commands().is_empty(), "nothing may run for rejected input");
}

#[tokio::test]
async fn files_run_as_the_site_account_and_stay_in_its_home() {
    let (_d, h, runner, _) = setup(|c| {
        if c.args.contains(&"find".to_string()) {
            CommandOutput {
                success: true,
                stdout: "d\t4096\t1700000000.5\tpublic\nf\t12\t1700000100.0\tindex.html\n".into(),
                stderr: String::new(),
            }
        } else {
            CommandOutput::ok()
        }
    });
    let Response::Files(FsResponse::Entries { entries }) =
        call(&h, Request::Files(FsRequest::List { owner: "shop".into(), path: "/home/shop/htdocs".into() })).await
    else {
        panic!()
    };
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].name, "public", "directories first");
    assert!(runner.commands()[0].starts_with("runuser -u shop -- find /home/shop/htdocs"));

    for (owner, path) in [("shop", "/etc/passwd"), ("shop", "/home/other/x"), ("shop", "/home/shop/../../etc"), ("root", "/home/root/x")] {
        let r = call(&h, Request::Files(FsRequest::Read { owner: owner.into(), path: path.into(), max_bytes: 100 })).await;
        assert!(is_err(&r), "{owner} {path}");
    }
    let home = call(&h, Request::Files(FsRequest::Delete { owner: "shop".into(), path: "/home/shop".into() })).await;
    assert!(matches!(home, Response::Error(e) if e.code == "forbidden"));
}

#[tokio::test]
async fn file_upload_is_decoded_and_streamed_to_dd() {
    let (_d, h, runner, inputs) = setup(|_| CommandOutput::ok());
    use base64::Engine as _;
    let data_b64 = base64::engine::general_purpose::STANDARD.encode(b"hello");
    let req = FsRequest::Write { owner: "shop".into(), path: "/home/shop/a.txt".into(), data_b64 };
    assert!(matches!(call(&h, Request::Files(req)).await, Response::Files(FsResponse::Done)));
    assert_eq!(runner.commands(), ["runuser -u shop -- dd of=/home/shop/a.txt status=none"]);
    assert_eq!(inputs.lock().unwrap().as_slice(), ["hello"]);
    let bad = FsRequest::Write { owner: "shop".into(), path: "/home/shop/a.txt".into(), data_b64: "***".into() };
    assert!(is_err(&call(&h, Request::Files(bad)).await));
}

#[tokio::test]
async fn cron_replaces_the_crontab_with_a_safe_shell() {
    let (_d, h, runner, inputs) = setup(|_| CommandOutput::ok());
    let entries = vec![CronEntry { schedule: "*/5 * * * *".into(), command: "php /home/shop/artisan schedule:run".into() }];
    assert!(matches!(
        call(&h, Request::Cron(CronRequest::Set { owner: "shop".into(), entries })).await,
        Response::Cron(CronResponse::Done)
    ));
    assert_eq!(runner.commands(), ["crontab -u shop -"]);
    let text = inputs.lock().unwrap()[0].clone();
    assert!(text.contains("SHELL=/bin/sh"), "accounts have a nologin shell, cron needs a real one");
    assert!(text.contains("*/5 * * * * php /home/shop/artisan schedule:run"));

    for (schedule, command) in [("* * * *", "x"), ("* * * * *", "a\nb"), ("* * * * *", "date +%s"), ("@never", "x")] {
        let e = vec![CronEntry { schedule: schedule.into(), command: command.into() }];
        assert!(is_err(&call(&h, Request::Cron(CronRequest::Set { owner: "shop".into(), entries: e })).await), "{schedule} {command}");
    }
}

#[tokio::test]
async fn enabling_the_firewall_allows_ssh_and_the_panel_first() {
    let (_d, h, runner, _) = setup(|c| {
        if c.args.first().map(String::as_str) == Some("status") {
            CommandOutput { success: true, stdout: "Status: active\n\n     To                         Action      From\n     --                         ------      ----\n[ 1] 22/tcp                     ALLOW IN    Anywhere\n".into(), stderr: String::new() }
        } else {
            CommandOutput::ok()
        }
    });
    let Response::Firewall(f) = call(&h, Request::Firewall(FirewallRequest::Enable { panel_port: 8443 })).await else { panic!() };
    assert!(f.active);
    assert_eq!(f.rules.len(), 1);
    let cmds = runner.commands();
    let enable = cmds.iter().position(|c| c == "ufw --force enable").unwrap();
    for port in ["22/tcp", "80/tcp", "443/tcp", "8443/tcp"] {
        let allow = cmds.iter().position(|c| *c == format!("ufw allow {port}")).unwrap_or_else(|| panic!("{port} not allowed: {cmds:?}"));
        assert!(allow < enable, "{port} must be allowed before enabling");
    }
    let bad = FirewallRequest::Allow { port: 80, proto: Proto::Tcp, from: Some("1.2.3.4; reboot".into()) };
    assert!(is_err(&call(&h, Request::Firewall(bad)).await));
    let zero = FirewallRequest::Allow { port: 0, proto: Proto::Tcp, from: None };
    assert!(is_err(&call(&h, Request::Firewall(zero)).await));
}

#[tokio::test]
async fn php_pool_is_written_checked_and_reloaded_or_rolled_back() {
    let (dir, h, runner, _) = setup(|_| CommandOutput::ok());
    let rt = Runtime::Php {
        version: "8.3".into(),
        max_children: 10,
        memory_limit_mb: 512,
        max_execution_time: 90,
        upload_max_mb: 64,
        display_errors: false,
    };
    let req = SiteRequest::SetupRuntime { slug: "shop".into(), owner: "shop".into(), runtime: rt };
    assert!(matches!(call(&h, Request::Site(req)).await, Response::Site(SiteResponse::RuntimeReady)));
    let pool = std::fs::read_to_string(dir.path().join("etc/php/8.3/fpm/pool.d/xp-shop.conf")).unwrap();
    assert!(
        pool.contains("php_admin_value[memory_limit] = 512M")
            && pool.contains("php_admin_value[upload_max_filesize] = 64M")
            && pool.contains("user = shop")
            && pool.contains("php8.3-fpm-shop.sock")
            && pool.contains("open_basedir] = /home/shop")
    );
    assert_eq!(runner.commands(), ["php-fpm8.3 -t", "systemctl reload php8.3-fpm.service"]);

    // a pool php-fpm rejects is removed again
    let (dir, h, _, _) = setup(|c| if c.program.starts_with("php-fpm") { CommandOutput::failed("bad pool") } else { CommandOutput::ok() });
    let rt = Runtime::Php {
        version: "8.3".into(),
        max_children: 10,
        memory_limit_mb: 512,
        max_execution_time: 90,
        upload_max_mb: 64,
        display_errors: false,
    };
    let req = SiteRequest::SetupRuntime { slug: "shop".into(), owner: "shop".into(), runtime: rt };
    assert!(is_err(&call(&h, Request::Site(req)).await));
    assert!(!dir.path().join("etc/php/8.3/fpm/pool.d/xp-shop.conf").exists());
}

#[tokio::test]
async fn process_units_are_hardened_and_restricted() {
    let (dir, h, runner, _) = setup(|_| CommandOutput::ok());
    let ok = Runtime::Process {
        workdir: "/home/app/htdocs/app".into(),
        exec: vec!["/usr/bin/npm".into(), "start".into()],
        port: 3001,
        env: vec![("API_URL".into(), "http://127.0.0.1:9000".into())],
    };
    let req = SiteRequest::SetupRuntime { slug: "app".into(), owner: "app".into(), runtime: ok };
    assert!(matches!(call(&h, Request::Site(req)).await, Response::Site(SiteResponse::RuntimeReady)));
    let unit = std::fs::read_to_string(dir.path().join("etc/systemd/system/xp-app.service")).unwrap();
    for needle in [
        "User=app",
        "ExecStart=/usr/bin/npm start",
        "NoNewPrivileges=true",
        "ProtectSystem=strict",
        "Environment=\"PORT=3001\"",
        "API_URL=http://127.0.0.1:9000",
    ] {
        assert!(unit.contains(needle), "{needle} missing in\n{unit}");
    }
    assert!(runner.commands().contains(&"systemctl restart xp-app.service".to_string()));

    for (exec, env) in [
        (vec!["/bin/sh", "-c", "id"], vec![]),
        (vec!["/usr/bin/node", "a; id"], vec![]),
        (vec!["/usr/bin/node", "app.js"], vec![("LD_PRELOAD", "/tmp/x.so")]),
        (vec!["/usr/bin/node", "app.js"], vec![("lower", "x")]),
        (vec!["/usr/bin/node", "app.js"], vec![("K", "a\"b")]),
    ] {
        let rt = Runtime::Process {
            workdir: "/home/app/htdocs/app".into(),
            exec: exec.iter().map(|s| s.to_string()).collect(),
            port: 3001,
            env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        };
        let req = SiteRequest::SetupRuntime { slug: "app".into(), owner: "app".into(), runtime: rt };
        assert!(is_err(&call(&h, Request::Site(req)).await), "{exec:?} {env:?}");
    }
}

#[tokio::test]
async fn certbot_runs_webroot_and_installs_next_to_the_site_files() {
    let (dir, h, runner, _) = setup(|_| CommandOutput::ok());
    // pretend certbot produced its live directory
    let live = dir.path().join("etc/letsencrypt/live/shop");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::write(live.join("fullchain.pem"), "-----BEGIN CERTIFICATE-----\nAA\n-----END CERTIFICATE-----\n").unwrap();
    std::fs::write(live.join("privkey.pem"), "-----BEGIN PRIVATE KEY-----\nBB\n-----END PRIVATE KEY-----\n").unwrap();

    let req = CertRequest::Issue {
        slug: "shop".into(),
        domains: vec!["shop.example.com".into(), "www.shop.example.com".into()],
        email: "ops@example.com".into(),
        staging: true,
        dns_cloudflare_token: None,
    };
    assert!(matches!(call(&h, Request::Cert(req)).await, Response::Cert(CertResponse::Issued { .. })));
    let cmd = &runner.commands()[0];
    assert!(cmd.starts_with("certbot certonly --webroot -w "), "{cmd}");
    for needle in
        ["--cert-name shop", "-d shop.example.com", "-d www.shop.example.com", "--staging", "--email ops@example.com", "--non-interactive"]
    {
        assert!(cmd.contains(needle), "{needle} missing in {cmd}");
    }
    let ssl = Layout::under(dir.path()).site_ssl_dir("shop");
    assert!(std::fs::read_to_string(ssl.join("privkey.pem")).unwrap().contains("BB"));

    for (domains, email) in
        [(vec!["*.example.com"], "a@b.co"), (vec!["a b.com"], "a@b.co"), (vec![], "a@b.co"), (vec!["a.com"], "not an email")]
    {
        let req = CertRequest::Issue {
            slug: "shop".into(),
            domains: domains.iter().map(|s| s.to_string()).collect(),
            email: email.into(),
            staging: false,
            dns_cloudflare_token: None,
        };
        assert!(is_err(&call(&h, Request::Cert(req)).await), "{domains:?} {email}");
    }
}

const CF_TOKEN: &str = "cf_token_0123456789abcdefghijklmnop";

#[tokio::test]
async fn wildcard_certificates_use_dns_01_with_a_one_shot_credentials_file() {
    let (dir, h, runner, _) = setup(|_| CommandOutput::ok());
    let live = dir.path().join("etc/letsencrypt/live/shop");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::write(live.join("fullchain.pem"), "-----BEGIN CERTIFICATE-----\nAA\n-----END CERTIFICATE-----\n").unwrap();
    std::fs::write(live.join("privkey.pem"), "-----BEGIN PRIVATE KEY-----\nBB\n-----END PRIVATE KEY-----\n").unwrap();

    let issue = |token: &str| CertRequest::Issue {
        slug: "shop".into(),
        domains: vec!["example.com".into(), "*.example.com".into()],
        email: "ops@example.com".into(),
        staging: false,
        dns_cloudflare_token: Some(token.into()),
    };
    assert!(matches!(call(&h, Request::Cert(issue(CF_TOKEN))).await, Response::Cert(CertResponse::Issued { .. })));
    let cmd = &runner.commands()[0];
    assert!(cmd.starts_with("certbot certonly --dns-cloudflare --dns-cloudflare-credentials "), "{cmd}");
    assert!(cmd.contains("-d *.example.com") && !cmd.contains("--webroot"), "{cmd}");
    assert!(!cmd.contains(CF_TOKEN), "the token must not appear in the argument list");
    let ini = Layout::under(dir.path()).ssl_root.join(".cloudflare-shop.ini");
    assert!(!ini.exists(), "the credentials file does not outlive the run");

    // a token that is not one, or a name that is not a domain, never reaches certbot
    let before = runner.commands().len();
    assert!(is_err(&call(&h, Request::Cert(issue("short"))).await));
    assert!(is_err(&call(&h, Request::Cert(issue("has space in it 0123456789"))).await));
    assert_eq!(runner.commands().len(), before);
}

#[tokio::test]
async fn cloudflare_calls_keep_the_token_out_of_arguments_and_the_audit_log() {
    let (dir, h, runner, inputs) = setup(|c| {
        if c.program == "curl" {
            CommandOutput { success: true, stdout: "{\"success\":true,\"result\":[]}\n200".into(), stderr: String::new() }
        } else {
            CommandOutput::ok()
        }
    });
    let api = |method: &str, path: &str, token: &str| {
        Request::Cloudflare(CloudflareRequest::Api { method: method.into(), path: path.into(), token: token.into(), body: None })
    };
    let Response::Cloudflare(CloudflareResponse::Api { status, body }) = call(&h, api("GET", "/zones?per_page=50", CF_TOKEN)).await else {
        panic!()
    };
    assert_eq!((status, body.as_str()), (200, "{\"success\":true,\"result\":[]}"));
    assert!(runner.commands().iter().all(|c| !c.contains(CF_TOKEN)), "{:?}", runner.commands());
    assert!(inputs.lock().unwrap().iter().any(|i| i.contains("Authorization: Bearer cf_token_")), "the token travels on stdin");
    let log = std::fs::read_to_string(dir.path().join("audit.log")).unwrap();
    assert!(!log.contains(CF_TOKEN) && log.contains("GET /zones?per_page=50"));

    // one host, one API prefix, a closed set of methods
    let before = runner.commands().len();
    for (m, p) in
        [("GET", "//evil.example/x"), ("GET", "/zones/../../etc"), ("GET", "/a b"), ("TRACE", "/zones"), ("GET", "zones"), ("GET", "/x;rm")]
    {
        assert!(is_err(&call(&h, api(m, p, CF_TOKEN)).await), "{m} {p}");
    }
    assert_eq!(runner.commands().len(), before);
}

#[tokio::test]
async fn backups_are_listed_validated_and_restored_as_the_owner() {
    let (dir, h, runner, _) = setup(|_| CommandOutput::ok());
    let Response::Backup(BackupResponse::Created { info }) =
        call(&h, Request::Backup(BackupRequest::Create { slug: "shop".into(), owner: "shop".into() })).await
    else {
        panic!()
    };
    assert!(info.file.starts_with("shop-") && info.file.ends_with(".tar.gz"));
    assert!(runner.commands()[0].starts_with("tar -czf ") && runner.commands()[0].ends_with("-C /home/shop ."));

    let backups = dir.path().join("var/backups/extrapanel");
    std::fs::write(backups.join("shop-20260101-000000.tar.gz"), b"x").unwrap();
    std::fs::write(backups.join("notes.txt"), b"x").unwrap();
    let Response::Backup(BackupResponse::List { backups: list }) = call(&h, Request::Backup(BackupRequest::List)).await else { panic!() };
    assert_eq!(list.len(), 1, "only valid archive names are listed");

    for file in ["../x.tar.gz", "a/b.tar.gz", "x.zip"] {
        assert!(is_err(&call(&h, Request::Backup(BackupRequest::Delete { file: file.into() })).await), "{file}");
    }
    let restore = BackupRequest::Restore { file: "shop-20260101-000000.tar.gz".into(), owner: "shop".into() };
    assert!(matches!(call(&h, Request::Backup(restore)).await, Response::Backup(BackupResponse::Done)));
    assert!(runner.commands().iter().any(|c| c == "chown -R shop:shop /home/shop"));
}

#[tokio::test]
async fn installing_nginx_wires_the_include_and_starts_it() {
    let (dir, h, runner, _) = setup(|_| CommandOutput::ok());
    let req = StackRequest::Install { component: Component::Nginx };
    assert!(matches!(call(&h, Request::Stack(req)).await, Response::Stack(StackResponse::Installed { .. })));
    let include = std::fs::read_to_string(dir.path().join("etc/nginx/conf.d/extrapanel.conf")).unwrap();
    assert!(include.contains("main.con[f];"), "{include}");
    let cmds = runner.commands();
    // package management runs outside the agent's own sandbox
    assert!(cmds[0].starts_with("systemd-run --quiet --wait --collect --pipe") && cmds[0].ends_with("apt-get update -q"), "{}", cmds[0]);
    assert!(cmds[1].starts_with("systemd-run ") && cmds[1].contains("apt-get install -y -q --no-install-recommends nginx"), "{}", cmds[1]);
    assert_eq!(cmds.last().unwrap(), "systemctl enable --now nginx.service");

    let php = StackRequest::Install { component: Component::Php("8.4;x".into()) };
    assert!(is_err(&call(&h, Request::Stack(php)).await));
}

#[tokio::test]
async fn installing_caddy_replaces_the_welcome_page_config_and_keeps_a_copy() {
    let (dir, h, runner, _) = setup(|_| CommandOutput::ok());
    let caddyfile = dir.path().join("etc/caddy/Caddyfile");
    std::fs::create_dir_all(caddyfile.parent().unwrap()).unwrap();
    std::fs::write(&caddyfile, ":80 {\n    respond \"welcome\"\n}\n").unwrap();

    let req = StackRequest::Install { component: Component::Caddy };
    assert!(matches!(call(&h, Request::Stack(req)).await, Response::Stack(StackResponse::Installed { .. })));
    let main = std::fs::read_to_string(&caddyfile).unwrap();
    assert!(main.contains("Managed by ExtraPanel") && main.contains("extrapanel/main.conf"), "{main}");
    assert!(std::fs::read_to_string(dir.path().join("etc/caddy/Caddyfile.dist")).unwrap().contains("welcome"));
    // the file the Caddyfile imports exists from the start, with automatic HTTPS off
    let shared = std::fs::read_to_string(dir.path().join("etc/caddy/extrapanel/main.conf")).unwrap();
    assert!(shared.contains("auto_https off"));
    assert_eq!(runner.commands().last().unwrap(), "systemctl enable --now caddy.service");

    // installing again must not turn our own file into a "backup"
    std::fs::write(dir.path().join("etc/caddy/Caddyfile.dist"), "original").unwrap();
    let req = StackRequest::Install { component: Component::Caddy };
    assert!(matches!(call(&h, Request::Stack(req)).await, Response::Stack(StackResponse::Installed { .. })));
    assert_eq!(std::fs::read_to_string(dir.path().join("etc/caddy/Caddyfile.dist")).unwrap(), "original");
}

#[tokio::test]
async fn installing_openlitespeed_adds_its_repository_and_includes_the_panel_tree() {
    let (dir, h, runner, _) = setup(|_| CommandOutput::ok());
    std::fs::create_dir_all(dir.path().join("etc")).unwrap();
    std::fs::write(dir.path().join("etc/os-release"), "NAME=\"Debian GNU/Linux\"\nVERSION_CODENAME=bookworm\n").unwrap();
    let lsws = dir.path().join("usr/local/lsws/conf");
    std::fs::create_dir_all(&lsws).unwrap();
    std::fs::write(lsws.join("httpd_config.conf"), "serverName lsws\n").unwrap();

    let req = StackRequest::Install { component: Component::OpenLiteSpeed };
    assert!(matches!(call(&h, Request::Stack(req)).await, Response::Stack(StackResponse::Installed { .. })));
    let list = std::fs::read_to_string(dir.path().join("etc/apt/sources.list.d/lst_debian_repo.list")).unwrap();
    assert_eq!(list.trim(), "deb https://rpms.litespeedtech.com/debian/ bookworm main");
    let cmds = runner.commands();
    assert!(cmds.iter().any(|c| c.starts_with("curl -fsSL") && c.contains("https://rpms.litespeedtech.com/debian/lst_repo.gpg")));
    assert!(cmds.iter().any(|c| c.starts_with("openssl req -x509")), "the HTTPS listener needs a default certificate");
    let config = std::fs::read_to_string(lsws.join("httpd_config.conf")).unwrap();
    assert!(config.starts_with("serverName lsws") && config.contains("extrapanel/main.conf"), "{config}");
    assert!(lsws.join("httpd_config.conf.xp-orig").exists(), "the vendor file is kept as it was");
    assert!(lsws.join("extrapanel/main.conf").exists());
    assert_eq!(cmds.last().unwrap(), "systemctl enable --now lshttpd.service");
}

#[tokio::test]
async fn nginx_with_apache_moves_apache_to_loopback_and_refuses_when_apache_serves_sites() {
    let (dir, h, runner, _) = setup(|_| CommandOutput::ok());
    let apache_sites = dir.path().join("etc/apache2/extrapanel/sites");
    std::fs::create_dir_all(&apache_sites).unwrap();
    std::fs::write(apache_sites.join("shop.conf"), "x").unwrap();
    let req = StackRequest::Install { component: Component::NginxApache };
    let busy = call(&h, Request::Stack(req.clone())).await;
    assert!(matches!(&busy, Response::Error(e) if e.code == "conflict"), "{busy:?}");
    assert!(runner.commands().is_empty(), "nothing is touched before the refusal");

    std::fs::remove_file(apache_sites.join("shop.conf")).unwrap();
    assert!(matches!(call(&h, Request::Stack(req)).await, Response::Stack(StackResponse::Installed { .. })));
    let ports = std::fs::read_to_string(dir.path().join("etc/apache2/ports.conf")).unwrap();
    assert!(ports.contains("Listen 127.0.0.1:8080") && !ports.contains("Listen 80\n"));
    let cmds = runner.commands();
    assert!(cmds.contains(&"a2enmod remoteip".to_string()) && cmds.contains(&"a2enconf extrapanel".to_string()));
    assert!(cmds.contains(&"systemctl enable --now nginx.service".to_string()));
    assert!(cmds.contains(&"systemctl enable --now apache2.service".to_string()));
    // both halves are wired in
    assert!(dir.path().join("etc/nginx/conf.d/extrapanel.conf").exists());
    assert!(std::fs::read_to_string(dir.path().join("etc/apache2/conf-available/extrapanel.conf")).unwrap().contains("apache/main.conf"));
    assert!(dir.path().join("etc/nginx/extrapanel/apache/main.conf").exists());
}

#[tokio::test]
async fn dns_zones_are_validated_rendered_and_loaded_with_pdnsutil() {
    use xp_core::dns::{Record, RecordType};
    let (dir, h, runner, _) = setup(|c| {
        if c.program == "dpkg-query" && c.args.iter().any(|a| a == "pdns-server") {
            CommandOutput { success: true, stdout: "install ok installed".into(), stderr: String::new() }
        } else if c.program == "ip" && c.args.contains(&"-4".to_string()) {
            CommandOutput { success: true, stdout: "1.1.1.1 via 10.0.0.1 dev eth0 src 203.0.113.7 uid 0\n".into(), stderr: String::new() }
        } else if c.program == "ip" {
            CommandOutput::failed("Network is unreachable")
        } else {
            CommandOutput::ok()
        }
    });
    let rec = |name: &str, rtype, content: &str| Record { name: name.into(), rtype, content: content.into(), ttl: 3600, priority: None };
    let set = |zone: &str, records: Vec<Record>| {
        Request::Dns(DnsRequest::SetZone { zone: zone.into(), serial: 2026111801, primary_ns: "ns1.example.com".into(), records })
    };

    let ok = call(&h, set("Example.com", vec![rec("@", RecordType::A, "203.0.113.7"), rec("www", RecordType::Cname, "@")])).await;
    assert!(matches!(ok, Response::Dns(DnsResponse::Done)), "{ok:?}");
    let file = dir.path().join("var/lib/extrapanel/dns/example.com.zone");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("$ORIGIN example.com.") && text.contains("www 3600 IN CNAME @"), "{text}");
    assert!(runner.commands().iter().any(|c| c.starts_with("pdnsutil load-zone example.com ") && c.ends_with("example.com.zone")));

    // nothing the name server could choke on, or that could be abused, gets as far as the file
    let before = runner.commands().len();
    for (zone, records) in [
        ("../etc", vec![]),
        ("example.com", vec![rec("@", RecordType::A, "not-an-ip")]),
        ("example.com", vec![rec("www", RecordType::A, "1.2.3.4"), rec("www", RecordType::Cname, "x.example.com")]),
        ("example.com", vec![rec("a b", RecordType::A, "1.2.3.4")]),
    ] {
        assert!(is_err(&call(&h, set(zone, records)).await), "{zone}");
    }
    assert_eq!(runner.commands().len(), before, "rejected zones never reach pdnsutil");

    assert!(matches!(
        call(&h, Request::Dns(DnsRequest::DeleteZone { zone: "example.com".into() })).await,
        Response::Dns(DnsResponse::Done)
    ));
    assert!(!file.exists() && runner.commands().contains(&"pdnsutil delete-zone example.com".to_string()));

    let Response::Dns(DnsResponse::Addresses { ipv4, ipv6 }) = call(&h, Request::Dns(DnsRequest::DetectAddresses)).await else { panic!() };
    assert_eq!((ipv4.as_deref(), ipv6), (Some("203.0.113.7"), None));
}

#[tokio::test]
async fn installing_powerdns_frees_port_53_and_switches_to_its_sqlite_backend() {
    let (dir, h, runner, _) = setup(|_| CommandOutput::ok());
    let pdns = dir.path().join("etc/powerdns/pdns.d");
    std::fs::create_dir_all(&pdns).unwrap();
    std::fs::write(pdns.join("bind.conf"), "launch=bind\n").unwrap();
    let doc = dir.path().join("usr/share/doc/pdns-backend-sqlite3");
    std::fs::create_dir_all(&doc).unwrap();
    std::fs::write(doc.join("schema.sqlite3.sql"), "CREATE TABLE domains (id INTEGER);").unwrap();

    let req = StackRequest::Install { component: Component::PowerDns };
    assert!(matches!(call(&h, Request::Stack(req)).await, Response::Stack(StackResponse::Installed { .. })));
    let cmds = runner.commands();
    let resolved = cmds.iter().position(|c| c == "systemctl restart systemd-resolved.service").expect("the stub listener must go first");
    let apt = cmds.iter().position(|c| c.contains("apt-get install")).unwrap();
    assert!(resolved < apt, "port 53 is freed before the package starts the server");
    let stub = std::fs::read_to_string(dir.path().join("etc/systemd/resolved.conf.d/extrapanel-dns.conf")).unwrap();
    assert!(stub.contains("DNSStubListener=no"));
    assert!(!pdns.join("bind.conf").exists() && pdns.join("bind.conf.xp-disabled").exists());
    assert!(std::fs::read_to_string(pdns.join("extrapanel.conf")).unwrap().contains("launch=gsqlite3"));
    assert!(cmds.iter().any(|c| c.starts_with("sqlite3 ") && c.ends_with("pdns.sqlite3")));
    assert_eq!(cmds.last().unwrap(), "systemctl enable --now pdns.service");
}

type Seen = Arc<Mutex<Vec<(String, Vec<String>, Vec<(String, String)>)>>>;

fn recording() -> (Seen, impl Fn(&Command) -> CommandOutput + Send + Sync + 'static) {
    let seen: Seen = Arc::default();
    let log = seen.clone();
    (seen, move |c: &Command| {
        log.lock().unwrap().push((c.program.clone(), c.args.clone(), c.env.clone()));
        CommandOutput::ok()
    })
}

fn local_repo() -> ResticAccess {
    ResticAccess {
        repo: ResticRepo::Local { path: "/var/backups/restic".into() },
        password: "a repository passphrase".into(),
        s3_key_id: None,
        s3_secret: None,
    }
}

#[tokio::test]
async fn restic_backups_dump_databases_first_and_keep_secrets_in_the_environment() {
    let (seen, script) = recording();
    let (dir, h, _runner, _) = setup(script);
    let req = ResticRequest::Backup {
        access: local_repo(),
        owners: vec!["shop".into()],
        databases: vec![(DbEngine::Mysql, "shop_db".into()), (DbEngine::Postgres, "shop_pg".into())],
    };
    let r = call(&h, Request::Restic(req)).await;
    assert!(matches!(r, Response::Restic(ResticResponse::Done { .. })), "{r:?}");

    let calls = seen.lock().unwrap().clone();
    let programs: Vec<&str> = calls.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(programs, ["chgrp", "chmod", "mysqldump", "runuser", "restic"], "dumps come before the snapshot");
    let restic = calls.last().unwrap();
    let args = restic.1.join(" ");
    assert!(args.starts_with("-r /var/backups/restic backup --tag extrapanel"), "{args}");
    assert!(args.contains("/home/shop") && args.contains("var/backups/extrapanel/dumps"), "{args}");
    assert!(calls.iter().all(|c| !c.1.join(" ").contains("repository passphrase")), "the password never appears in an argument list");
    assert!(restic.2.contains(&("RESTIC_PASSWORD".to_string(), "a repository passphrase".to_string())));
    assert!(!dir.path().join("var/backups/extrapanel/dumps").exists(), "plain-text dumps are removed after the run");
    let log = std::fs::read_to_string(dir.path().join("audit.log")).unwrap();
    assert!(!log.contains("repository passphrase") && log.contains("backup 1 sites, 2 databases"));
}

#[tokio::test]
async fn restic_input_is_validated_before_anything_runs() {
    let (seen, script) = recording();
    let (_d, h, _r, _) = setup(script);
    let with = |repo: ResticRepo| ResticAccess { repo, ..local_repo() };
    let bad_repos = [
        ResticRepo::Local { path: "/etc".into() },
        ResticRepo::Local { path: "/home/shop/backups".into() },
        ResticRepo::Local { path: "relative/dir".into() },
        ResticRepo::Local { path: "/var/backups/../etc".into() },
        ResticRepo::Local { path: "/var/backups/a b".into() },
        ResticRepo::Sftp { user: "root; id".into(), host: "backup.example.com".into(), port: 22, path: "/srv/b".into() },
        ResticRepo::Sftp { user: "bk".into(), host: "-oProxyCommand=x".into(), port: 22, path: "/srv/b".into() },
        ResticRepo::S3 { endpoint: "http://s3.example.com".into(), bucket: "b".into(), prefix: "".into() },
        ResticRepo::S3 { endpoint: "https://127.0.0.1".into(), bucket: "b".into(), prefix: "".into() },
        ResticRepo::S3 { endpoint: "https://s3.example.com".into(), bucket: "a/b".into(), prefix: "".into() },
    ];
    for repo in bad_repos {
        let r = call(&h, Request::Restic(ResticRequest::Snapshots { access: with(repo.clone()) })).await;
        assert!(is_err(&r), "{repo:?}");
    }
    let no_keys = ResticRepo::S3 { endpoint: "https://s3.example.com".into(), bucket: "b".into(), prefix: "xp".into() };
    assert!(is_err(&call(&h, Request::Restic(ResticRequest::Snapshots { access: with(no_keys) })).await), "S3 needs keys");
    let short = ResticAccess { password: "short".into(), ..local_repo() };
    assert!(is_err(&call(&h, Request::Restic(ResticRequest::Check { access: short })).await));
    for snapshot in ["--help", "../x", "latest; id", ""] {
        let req = ResticRequest::Restore { access: local_repo(), snapshot: snapshot.into(), owner: "shop".into() };
        assert!(is_err(&call(&h, Request::Restic(req)).await), "{snapshot:?}");
    }
    for owner in ["../root", "root; id", ""] {
        let req = ResticRequest::Backup { access: local_repo(), owners: vec![owner.into()], databases: vec![] };
        assert!(is_err(&call(&h, Request::Restic(req)).await), "{owner:?}");
    }
    let req = ResticRequest::Forget { access: local_repo(), keep_daily: 0, keep_weekly: 0, keep_monthly: 0 };
    assert!(is_err(&call(&h, Request::Restic(req)).await), "a policy that keeps nothing would erase every backup");
    assert!(seen.lock().unwrap().is_empty(), "nothing reached restic");
}

#[tokio::test]
async fn restic_s3_keys_go_in_the_environment_and_snapshots_are_listed() {
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let (_d, h, _r, _) = setup(move |c| {
        log.lock().unwrap().push((c.program.clone(), c.args.clone(), c.env.clone()));
        if c.args.contains(&"snapshots".to_string()) {
            CommandOutput {
                success: true,
                stdout: r#"[{"short_id":"abcd1234","time":"2026-11-18T03:00:00Z","hostname":"srv","paths":["/home/shop"]}]"#.into(),
                stderr: String::new(),
            }
        } else if c.args.contains(&"init".to_string()) {
            CommandOutput::failed("Fatal: create key in repository at s3:... failed: config file already exists")
        } else {
            CommandOutput::ok()
        }
    });
    let access = ResticAccess {
        repo: ResticRepo::S3 { endpoint: "https://s3.example.com".into(), bucket: "backups".into(), prefix: "srv1".into() },
        password: "a repository passphrase".into(),
        s3_key_id: Some("AKIAEXAMPLE".into()),
        s3_secret: Some("secret/key+value".into()),
    };
    let Response::Restic(ResticResponse::Snapshots { snapshots }) =
        call(&h, Request::Restic(ResticRequest::Snapshots { access: access.clone() })).await
    else {
        panic!()
    };
    assert_eq!((snapshots[0].id.as_str(), snapshots[0].paths[0].as_str()), ("abcd1234", "/home/shop"));
    // an existing repository is not an error when initialising
    assert!(matches!(call(&h, Request::Restic(ResticRequest::Init { access })).await, Response::Restic(ResticResponse::Done { .. })));

    let calls = seen.lock().unwrap().clone();
    assert_eq!(calls[0].1[..2], ["-r".to_string(), "s3:https://s3.example.com/backups/srv1".to_string()]);
    assert!(calls[0].2.contains(&("AWS_SECRET_ACCESS_KEY".to_string(), "secret/key+value".to_string())));
    assert!(calls.iter().all(|c| !c.1.join(" ").contains("secret/key+value")));
}

#[tokio::test]
async fn the_malware_scan_combines_clamav_and_web_shell_patterns_and_quarantines_as_the_owner() {
    let (_d, h, runner, _) = setup(|c| match c.program.as_str() {
        "clamscan" if c.args.contains(&"--version".to_string()) => CommandOutput::ok(),
        "clamscan" => CommandOutput {
            success: false, // clamscan exits 1 when it finds something
            stdout: "/home/shop/htdocs/uploads/x.php: Php.Trojan.Agent-1 FOUND\n".into(),
            stderr: String::new(),
        },
        "grep" if c.args.iter().any(|a| a.contains("base64_decode")) => CommandOutput {
            success: true,
            stdout: "/home/shop/htdocs/uploads/x.php\n/home/shop/htdocs/wp-content/old.php\n/home/shop/htdocs/old.php.xp-quarantine\n"
                .into(),
            stderr: String::new(),
        },
        "grep" => CommandOutput { success: false, stdout: String::new(), stderr: String::new() },
        _ => CommandOutput::ok(),
    });
    let Response::Security(SecurityResponse::Scan { engine, findings, truncated }) =
        call(&h, Request::Security(SecurityRequest::Scan { owner: "shop".into() })).await
    else {
        panic!()
    };
    assert_eq!(engine, "clamav + heuristics");
    assert!(!truncated);
    let desc: Vec<String> = findings.iter().map(|f| format!("{} {}", f.path, f.signature)).collect();
    assert_eq!(
        desc,
        [
            "/home/shop/htdocs/uploads/x.php Heuristic.PHP.EvalDecode",
            "/home/shop/htdocs/uploads/x.php Php.Trojan.Agent-1",
            "/home/shop/htdocs/wp-content/old.php Heuristic.PHP.EvalDecode",
        ],
        "already quarantined files are not reported again"
    );
    // grep and clamscan never follow symlinks out of the home directory, and only look there
    let cmds = runner.commands();
    assert!(cmds.iter().any(|c| c.starts_with("grep -rIlE") && c.ends_with("-- /home/shop")));
    assert!(cmds.iter().all(|c| !c.starts_with("grep -R")));

    let q = |path: &str| Request::Security(SecurityRequest::Quarantine { owner: "shop".into(), path: path.into() });
    assert!(matches!(call(&h, q("/home/shop/htdocs/uploads/x.php")).await, Response::Security(SecurityResponse::Done)));
    let cmds = runner.commands();
    assert!(
        cmds.contains(
            &"runuser -u shop -- mv -- /home/shop/htdocs/uploads/x.php /home/shop/htdocs/uploads/x.php.xp-quarantine".to_string()
        ),
        "{cmds:?}"
    );
    assert!(cmds.contains(&"runuser -u shop -- chmod 000 -- /home/shop/htdocs/uploads/x.php.xp-quarantine".to_string()));
    let un = Request::Security(SecurityRequest::Unquarantine {
        owner: "shop".into(),
        path: "/home/shop/htdocs/uploads/x.php.xp-quarantine".into(),
    });
    assert!(matches!(call(&h, un).await, Response::Security(SecurityResponse::Done)));
    assert!(
        runner.commands().contains(
            &"runuser -u shop -- mv -- /home/shop/htdocs/uploads/x.php.xp-quarantine /home/shop/htdocs/uploads/x.php".to_string()
        )
    );

    // nothing outside the site's own directory, and nothing that is not in quarantine, can be touched
    let before = runner.commands().len();
    for path in
        ["/etc/passwd", "/home/other/x.php", "/home/shop", "/home/shop/../other/x", "/home/shop/a\nb", "/home/shop/x.php.xp-quarantine"]
    {
        assert!(is_err(&call(&h, q(path)).await), "{path:?}");
    }
    let bad = Request::Security(SecurityRequest::Unquarantine { owner: "shop".into(), path: "/home/shop/x.php".into() });
    assert!(is_err(&call(&h, bad).await), "only quarantined files can be restored");
    assert!(is_err(&call(&h, Request::Security(SecurityRequest::Scan { owner: "../root".into() })).await));
    assert_eq!(runner.commands().len(), before);
}

/// A fake release server and installer tools: curl "downloads" files, openssl "verifies", tar "unpacks".
struct Release {
    signature_ok: bool,
    checksum_ok: bool,
    complete: bool,
}

fn release_script(r: Release) -> impl Fn(&Command) -> CommandOutput + Send + Sync + 'static {
    const TARBALL: &[u8] = b"pretend this is a gzip tarball";
    move |c| {
        let arg_after = |flag: &str| c.args.iter().position(|a| a == flag).and_then(|i| c.args.get(i + 1)).cloned();
        match c.program.as_str() {
            "curl" => {
                let (dest, url) = (arg_after("-o").unwrap(), c.args.last().unwrap().clone());
                let body: Vec<u8> = if url.contains("/api/v1/repos/") && url.contains("/releases?") {
                    // Forgejo's release list
                    br#"[{"tag_name":"v9.9.9","prerelease":false}]"#.to_vec()
                } else if url.ends_with("/latest") {
                    b"9.9.9\n".to_vec()
                } else if url.ends_with("SHA256SUMS") {
                    let hash = if r.checksum_ok { hex_sha256(TARBALL) } else { "0".repeat(64) };
                    format!("{hash}  extrapanel-9.9.9-linux-{}.tar.gz\n", if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" })
                        .into_bytes()
                } else if url.ends_with(".sig") {
                    b"sig".to_vec()
                } else {
                    TARBALL.to_vec()
                };
                std::fs::write(dest, body).unwrap();
                CommandOutput::ok()
            }
            "openssl" => {
                if r.signature_ok {
                    CommandOutput::ok()
                } else {
                    CommandOutput::failed("Signature Verification Failure")
                }
            }
            "tar" => {
                let into = std::path::PathBuf::from(arg_after("-C").unwrap());
                std::fs::create_dir_all(into.join("systemd")).unwrap();
                let mut files = vec!["extrapanel", "extrapaneld", "systemd/extrapanel.service", "systemd/extrapaneld.service"];
                if r.complete {
                    files.push("xp");
                }
                for f in files {
                    std::fs::write(into.join(f), b"x").unwrap();
                }
                CommandOutput::ok()
            }
            _ => CommandOutput::ok(),
        }
    }
}

fn hex_sha256(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    // a tiny independent implementation would be overkill: the agent's own dependency is available to the tests
    let digest = <sha2::Sha256 as sha2::Digest>::digest(bytes);
    digest.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Commands as they would read on the server, whatever separator the machine running the tests uses.
fn unix_paths(cmds: Vec<String>) -> Vec<String> {
    cmds.into_iter().map(|c| c.replace('\\', "/")).collect()
}

fn update_request(version: &str) -> Request {
    Request::Update(UpdateRequest::Apply { channel: "stable".into(), base_url: DEFAULT_UPDATE_URL.into(), version: version.into() })
}

fn with_key(dir: &tempfile::TempDir) {
    std::fs::create_dir_all(dir.path().join("etc/extrapanel")).unwrap();
    std::fs::write(dir.path().join("etc/extrapanel/release.pub"), "-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----\n").unwrap();
}

#[tokio::test]
async fn a_signed_release_is_verified_unpacked_and_switched_to() {
    let (dir, h, runner, _) = setup(release_script(Release { signature_ok: true, checksum_ok: true, complete: true }));
    with_key(&dir);
    let Response::Update(UpdateResponse::Check { latest, newer, .. }) =
        call(&h, Request::Update(UpdateRequest::Check { channel: "stable".into(), base_url: DEFAULT_UPDATE_URL.into() })).await
    else {
        panic!()
    };
    assert_eq!((latest.as_str(), newer), ("9.9.9", true));

    let r = call(&h, update_request("9.9.9")).await;
    assert!(matches!(r, Response::Update(UpdateResponse::Scheduled { ref to, .. }) if to == "9.9.9"), "{r:?}");
    let cmds = unix_paths(runner.commands());
    let pos = |needle: &str| cmds.iter().position(|c| c.contains(needle)).unwrap_or_else(|| panic!("{needle} missing in {cmds:#?}"));
    // the order is the point: nothing is switched before the signature and checksum are checked
    assert!(
        pos("openssl pkeyutl -verify") < pos("tar -xzf")
            && pos("tar -xzf") < pos("ln -sfn")
            && pos("ln -sfn") < pos("mv -T")
            && pos("mv -T") < pos("systemd-run")
    );
    assert!(cmds[pos("ln -sfn")].contains("opt/extrapanel/releases/9.9.9"));
    assert!(
        cmds[pos("systemd-run")].contains("--on-active=3")
            && cmds[pos("systemd-run")].ends_with("systemctl restart extrapaneld.service extrapanel.service")
    );
    assert!(
        cmds.iter().any(|c| c.starts_with("curl") && c.contains("--proto =https") && c.contains("--tlsv1.2")),
        "downloads insist on https"
    );
    // the default source is the project site: the channel's latest version, then the version's files
    assert!(cmds.iter().any(|c| c.starts_with("curl") && c.ends_with("https://extrapanel.whiledo.xyz/releases/stable/latest")));
    for f in ["SHA256SUMS", "SHA256SUMS.sig"] {
        let url = format!("https://extrapanel.whiledo.xyz/releases/9.9.9/{f}");
        assert!(cmds.iter().any(|c| c.starts_with("curl") && c.ends_with(&url)), "{url}");
    }
    assert!(dir.path().join("opt/extrapanel/releases/9.9.9/extrapaneld").exists());
    assert!(dir.path().join("var/lib/extrapanel/update-pending").exists(), "the switch is recorded for the new agent to confirm");
    assert!(!dir.path().join("var/lib/extrapanel/update/9.9.9").exists(), "downloads are cleaned up");

    // until it is confirmed, a second update is refused
    assert!(matches!(call(&h, update_request("9.9.10")).await, Response::Error(e) if e.code == "conflict"));
}

#[tokio::test]
async fn the_old_forgejo_release_source_still_works() {
    let (dir, h, runner, _) = setup(release_script(Release { signature_ok: true, checksum_ok: true, complete: true }));
    with_key(&dir);
    let check = Request::Update(UpdateRequest::Check { channel: "stable".into(), base_url: LEGACY_UPDATE_URL.into() });
    assert!(matches!(call(&h, check).await, Response::Update(UpdateResponse::Check { ref latest, .. }) if latest == "9.9.9"));
    let apply = Request::Update(UpdateRequest::Apply { channel: "stable".into(), base_url: LEGACY_UPDATE_URL.into(), version: "9.9.9".into() });
    assert!(matches!(call(&h, apply).await, Response::Update(UpdateResponse::Scheduled { .. })));
    let cmds = unix_paths(runner.commands());
    // the list comes from the Forgejo API, the files from the release tag
    assert!(cmds.iter().any(|c| c.starts_with("curl")
        && c.ends_with("https://git.whiledo.xyz/api/v1/repos/whileAI/extrapanel/releases?limit=1&draft=false&pre-release=false")));
    assert!(cmds.iter().any(|c| c.starts_with("curl") && c.ends_with("https://git.whiledo.xyz/whileAI/extrapanel/releases/download/v9.9.9/SHA256SUMS")));
}

#[tokio::test]
async fn anything_that_fails_verification_is_never_installed() {
    let cases = [
        ("a bad signature", Release { signature_ok: false, checksum_ok: true, complete: true }),
        ("a tampered tarball", Release { signature_ok: true, checksum_ok: false, complete: true }),
        ("an incomplete archive", Release { signature_ok: true, checksum_ok: true, complete: false }),
    ];
    for (what, release) in cases {
        let (dir, h, runner, _) = setup(release_script(release));
        with_key(&dir);
        assert!(is_err(&call(&h, update_request("9.9.9")).await), "{what}");
        assert!(!runner.commands().iter().any(|c| c.contains("ln -sfn") || c.contains("systemd-run")), "{what}: nothing was switched");
        assert!(!dir.path().join("var/lib/extrapanel/update-pending").exists(), "{what}");
        assert!(!dir.path().join("opt/extrapanel/releases/9.9.9").exists(), "{what}: no half-installed release stays behind");
    }

    // no key, no update; an old or odd version, no update
    let (dir, h, _r, _) = setup(release_script(Release { signature_ok: true, checksum_ok: true, complete: true }));
    assert!(is_err(&call(&h, update_request("9.9.9")).await), "without a release key nothing can be verified");
    with_key(&dir);
    for v in [env!("CARGO_PKG_VERSION"), "0.0.1", "../9.9.9", "9.9.9/../.."] {
        assert!(is_err(&call(&h, update_request(v)).await), "{v}");
    }
}

#[tokio::test]
async fn rollback_goes_to_the_newest_older_release() {
    let (dir, h, runner, _) = setup(|_| CommandOutput::ok());
    // the running version is the middle one: rollback never goes to it or to a newer release
    for v in ["0.0.5", "0.0.9", env!("CARGO_PKG_VERSION"), "99.0.0"] {
        std::fs::create_dir_all(dir.path().join("opt/extrapanel/releases").join(v)).unwrap();
    }
    std::fs::create_dir_all(dir.path().join("var/lib/extrapanel")).unwrap();
    std::fs::write(dir.path().join("var/lib/extrapanel/update-pending"), "{}").unwrap();
    let r = call(&h, Request::Update(UpdateRequest::Rollback)).await;
    assert!(matches!(r, Response::Update(UpdateResponse::RolledBack { ref to }) if to == "0.0.9"), "{r:?}");
    assert!(unix_paths(runner.commands()).iter().any(|c| c.starts_with("ln -sfn ") && c.contains("releases/0.0.9 ")));
    assert!(!dir.path().join("var/lib/extrapanel/update-pending").exists());

    let (_d, empty, _r, _) = setup(|_| CommandOutput::ok());
    assert!(is_err(&call(&empty, Request::Update(UpdateRequest::Rollback)).await), "nothing to go back to");
}

#[tokio::test]
async fn the_new_agent_confirms_a_healthy_update_and_undoes_a_failed_one() {
    use std::time::Duration;
    let marker = |dir: &tempfile::TempDir| {
        std::fs::create_dir_all(dir.path().join("var/lib/extrapanel")).unwrap();
        std::fs::write(dir.path().join("var/lib/extrapanel/update-pending"), format!(r#"{{"from":"0.0.9","to":"{}"}}"#, xp_core::VERSION))
            .unwrap();
        std::fs::create_dir_all(dir.path().join("opt/extrapanel/releases/0.0.9")).unwrap();
        dir.path().join("var/lib/extrapanel/update-pending")
    };

    // the panel stays up: the marker goes away and nothing is switched back
    let (dir, h, runner, _) = setup(|_| CommandOutput::ok());
    let m = marker(&dir);
    h.watch_update(Duration::from_millis(5), Duration::from_millis(30), Duration::from_secs(5)).await;
    assert!(!m.exists());
    assert!(!runner.commands().iter().any(|c| c.contains("ln -sfn")));

    // the panel never comes up: the agent goes back to the previous release by itself
    let (dir, h, runner, _) =
        setup(|c| if c.args.contains(&"is-active".to_string()) { CommandOutput::failed("inactive") } else { CommandOutput::ok() });
    let m = marker(&dir);
    h.watch_update(Duration::from_millis(5), Duration::from_millis(30), Duration::from_millis(80)).await;
    assert!(!m.exists());
    assert!(
        unix_paths(runner.commands()).iter().any(|c| c.starts_with("ln -sfn ") && c.contains("releases/0.0.9 ")),
        "{:?}",
        runner.commands()
    );

    // a marker that does not belong to this version is stale and just removed
    let (dir, h, runner, _) = setup(|_| CommandOutput::ok());
    std::fs::create_dir_all(dir.path().join("var/lib/extrapanel")).unwrap();
    let stale = dir.path().join("var/lib/extrapanel/update-pending");
    std::fs::write(&stale, r#"{"from":"0.0.1","to":"7.7.7"}"#).unwrap();
    h.watch_update(Duration::from_millis(5), Duration::from_millis(30), Duration::from_millis(80)).await;
    assert!(!stale.exists() && runner.commands().is_empty());
}

#[tokio::test]
async fn git_deploys_run_as_the_site_account_and_refuse_odd_remotes() {
    let (_d, h, runner, _) = setup(|c| {
        if c.args.contains(&"rev-parse".to_string()) {
            CommandOutput { success: true, stdout: "abc1234def\n".into(), stderr: String::new() }
        } else {
            CommandOutput::ok()
        }
    });
    let req = DeployRequest::Sync {
        owner: "app".into(),
        dir: "/home/app/htdocs/app".into(),
        repo_url: "https://git.example.com/me/app.git".into(),
        branch: "main".into(),
    };
    let Response::Deploy(DeployResponse::Synced { before, after }) = call(&h, Request::Deploy(req)).await else { panic!() };
    assert_eq!((before.as_deref(), after.as_str()), (Some("abc1234def"), "abc1234def"));
    let cmds = runner.commands();
    assert!(cmds.iter().all(|c| c.starts_with("runuser -u app -- env GIT_TERMINAL_PROMPT=0 GIT_SSH_COMMAND=")), "{cmds:?}");
    assert!(
        cmds.iter().any(|c| c.contains("fetch --depth 50 origin main"))
            && cmds.iter().any(|c| c.contains("checkout -f -B main FETCH_HEAD"))
    );

    for url in
        ["file:///etc", "ext::sh -c id", "-oProxyCommand=x", "https://exa mple.com/x.git", "https://host/../x", "ssh://host/x", "git@host"]
    {
        let req = DeployRequest::Sync { owner: "app".into(), dir: "/home/app/x".into(), repo_url: url.into(), branch: "main".into() };
        assert!(is_err(&call(&h, Request::Deploy(req)).await), "{url}");
    }
    for branch in ["--upload-pack=x", "a..b", ".hidden", "x y"] {
        let req = DeployRequest::Sync {
            owner: "app".into(),
            dir: "/home/app/x".into(),
            repo_url: "git@github.com:me/app.git".into(),
            branch: branch.into(),
        };
        assert!(is_err(&call(&h, Request::Deploy(req)).await), "{branch}");
    }
    let outside = DeployRequest::Sync {
        owner: "app".into(),
        dir: "/etc".into(),
        repo_url: "git@github.com:me/app.git".into(),
        branch: "main".into(),
    };
    assert!(is_err(&call(&h, Request::Deploy(outside)).await));
}

#[tokio::test]
async fn build_steps_have_no_shell_and_stay_in_the_site() {
    let (_d, h, runner, _) = setup(|_| CommandOutput::ok());
    let run = |argv: &[&str]| DeployRequest::Run {
        owner: "app".into(),
        dir: "/home/app/htdocs/app".into(),
        argv: argv.iter().map(|s| s.to_string()).collect(),
    };
    assert!(matches!(call(&h, Request::Deploy(run(&["npm", "ci"]))).await, Response::Deploy(DeployResponse::Done { .. })));
    assert_eq!(runner.commands(), ["runuser -u app -- npm ci"]);
    // the account may run any program of its own, but no shell syntax and no path outside the site gets through
    for bad in [vec!["npm", "ci; reboot"], vec!["/bin/sh"], vec!["-rf"], vec![], vec!["npm", "$(id)"], vec!["npm", "a|b"]] {
        assert!(is_err(&call(&h, Request::Deploy(run(&bad))).await), "{bad:?}");
    }
}

#[tokio::test]
async fn staging_copies_files_between_accounts() {
    let (_d, h, runner, _) = setup(|_| CommandOutput::ok());
    let req = DeployRequest::CloneFiles {
        from_owner: "live".into(),
        from_dir: "/home/live/htdocs/a.com".into(),
        to_owner: "stage".into(),
        to_dir: "/home/stage/htdocs/s.a.com".into(),
    };
    assert!(matches!(call(&h, Request::Deploy(req)).await, Response::Deploy(DeployResponse::Done { .. })));
    assert_eq!(
        runner.commands(),
        ["cp -a -- /home/live/htdocs/a.com/. /home/stage/htdocs/s.a.com", "chown -R stage:stage /home/stage/htdocs/s.a.com"]
    );
    let escape = DeployRequest::CloneFiles {
        from_owner: "live".into(),
        from_dir: "/etc".into(),
        to_owner: "stage".into(),
        to_dir: "/home/stage/x".into(),
    };
    assert!(is_err(&call(&h, Request::Deploy(escape)).await));
}
#[tokio::test]
async fn webhook_messages_are_posted_with_curl_and_the_url_is_checked() {
    let (_d, h, runner, inputs) = setup(|_| CommandOutput::ok());
    let ok = SecurityRequest::Notify { url: "https://hooks.slack.com/services/T0/B0/X".into(), text: "disk is full".into() };
    assert!(matches!(call(&h, Request::Security(ok)).await, Response::Security(SecurityResponse::Done)));
    assert!(runner.commands()[0].starts_with("curl -fsS --max-time 15 -X POST"));
    assert!(inputs.lock().unwrap()[0].contains("disk is full"), "the message travels on stdin");
    for url in [
        "http://hooks.example.com/x",
        "https://localhost/x",
        "https://192.168.0.5/x",
        "https://169.254.169.254/latest",
        "file:///etc/passwd",
    ] {
        let r = SecurityRequest::Notify { url: url.into(), text: "x".into() };
        assert!(is_err(&call(&h, Request::Security(r)).await), "{url}");
    }
}

#[tokio::test]
async fn the_audit_flags_open_databases_and_unban_validates_the_address() {
    let (_d, h, runner, _) = setup(|c| match c.program.as_str() {
        "ss" => CommandOutput {
            success: true,
            stdout: "LISTEN 0 80 0.0.0.0:3306 0.0.0.0:*\nLISTEN 0 128 0.0.0.0:22 0.0.0.0:*\n".into(),
            stderr: String::new(),
        },
        _ => CommandOutput::ok(),
    });
    let Response::Security(SecurityResponse::Audit { checks }) = call(&h, Request::Security(SecurityRequest::Audit)).await else {
        panic!()
    };
    let ports = checks.iter().find(|c| c.id == "open_ports").unwrap();
    assert_eq!(ports.status, CheckStatus::Fail);
    assert!(ports.detail.contains("3306"));
    assert!(checks.iter().any(|c| c.id == "firewall" && c.status == CheckStatus::Warn), "no ufw output means no firewall");
    let ok = SecurityRequest::Unban { ip: "203.0.113.7".into() };
    assert!(matches!(call(&h, Request::Security(ok)).await, Response::Security(SecurityResponse::Done)));
    assert!(runner.commands().contains(&"fail2ban-client unban 203.0.113.7".to_string()));
    assert!(is_err(&call(&h, Request::Security(SecurityRequest::Unban { ip: "1.2.3.4; reboot".into() })).await));
}
#[tokio::test]
async fn only_catalogue_apps_run_in_containers_with_fixed_flags() {
    let (_d, h, runner, _) = setup(|_| CommandOutput::ok());
    let run = |app: &str, port: u16| Request::Docker(DockerRequest::Run { app: app.into(), host_port: port });
    assert!(matches!(call(&h, run("uptime-kuma", 3101)).await, Response::Docker(DockerResponse::Done)));
    let cmds = runner.commands();
    assert_eq!(cmds[0], "docker pull louislam/uptime-kuma:1");
    let start = &cmds[1];
    for needle in [
        "run -d --name xp-app-uptime-kuma",
        "--label xp.app=uptime-kuma",
        "--restart unless-stopped",
        "--security-opt no-new-privileges",
        "-p 127.0.0.1:3101:3001",
        "-v xp-uptime-kuma-data:/app/data",
    ] {
        assert!(start.contains(needle), "{needle} missing in {start}");
    }
    assert!(!start.contains("--privileged") && !start.contains("docker.sock") && !start.contains("--network host"));
    for (app, port) in [("evil/image", 3101), ("../x", 3101), ("uptime-kuma", 80), ("uptime-kuma", 0)] {
        assert!(is_err(&call(&h, run(app, port)).await), "{app} {port}");
    }
    let rm = Request::Docker(DockerRequest::Remove { app: "uptime-kuma".into(), purge: true });
    assert!(matches!(call(&h, rm).await, Response::Docker(DockerResponse::Done)));
    assert!(runner.commands().contains(&"docker volume rm xp-uptime-kuma-data".to_string()));
}
#[tokio::test]
async fn wordpress_installs_as_the_site_account_with_secrets_on_stdin() {
    let (_d, h, runner, inputs) = setup(|_| CommandOutput::ok());
    let req = WpRequest::Install {
        owner: "blog".into(),
        dir: "/home/blog/htdocs/blog.example.com".into(),
        url: "https://blog.example.com".into(),
        title: "My Blog".into(),
        admin_user: "editor".into(),
        admin_email: "me@example.com".into(),
        admin_password: "Adm1n-Pass.word-2026".into(),
        db_name: "blog".into(),
        db_user: "blog".into(),
        db_password: "Db-Pass.word-2026-x".into(),
        locale: "en_US".into(),
    };
    assert!(matches!(call(&h, Request::Wordpress(req.clone())).await, Response::Wordpress(WpResponse::Done { .. })));
    let cmds = runner.commands();
    assert!(
        cmds.iter().all(|c| c.starts_with("runuser -u blog -- /usr/local/bin/wp --no-color --path=/home/blog/htdocs/blog.example.com")),
        "{cmds:?}"
    );
    assert!(cmds.iter().all(|c| !c.contains("Adm1n-Pass") && !c.contains("Db-Pass")), "secrets must not be arguments: {cmds:?}");
    assert_eq!(inputs.lock().unwrap().as_slice(), ["Db-Pass.word-2026-x\n", "Adm1n-Pass.word-2026\n"]);
    assert!(cmds[0].contains("core download") && cmds[1].contains("config create") && cmds[2].contains("core install"));

    for (url, user, locale) in [
        ("javascript:alert(1)", "editor", "en_US"),
        ("https://blog.example.com", "ed itor", "en_US"),
        ("https://blog.example.com", "editor", "en_US; id"),
    ] {
        let WpRequest::Install { owner, dir, title, admin_email, admin_password, db_name, db_user, db_password, .. } = req.clone() else {
            unreachable!()
        };
        let bad = WpRequest::Install {
            owner,
            dir,
            url: url.into(),
            title,
            admin_user: user.into(),
            admin_email,
            admin_password,
            db_name,
            db_user,
            db_password,
            locale: locale.into(),
        };
        assert!(is_err(&call(&h, Request::Wordpress(bad)).await), "{url} {user} {locale}");
    }
}

#[tokio::test]
async fn wordpress_status_reads_versions_and_available_updates() {
    let (_d, h, _, _) = setup(|c| {
        let out = |s: &str| CommandOutput { success: true, stdout: s.into(), stderr: String::new() };
        let joined = c.args.join(" ");
        if joined.contains("core version") {
            out("6.6.1\n")
        } else if joined.contains("check-update") {
            out(r#"[{"version":"6.7.2"}]"#)
        } else if joined.contains("plugin list") {
            out(r#"[{"name":"akismet","status":"active","version":"5.3","update":"available"}]"#)
        } else {
            CommandOutput::ok()
        }
    });
    let req = WpRequest::Status { owner: "blog".into(), dir: "/home/blog/htdocs/blog.example.com".into() };
    let Response::Wordpress(WpResponse::Status { installed, version, core_update, plugins }) = call(&h, Request::Wordpress(req)).await
    else {
        panic!()
    };
    assert!(installed);
    assert_eq!((version.as_deref(), core_update.as_deref()), (Some("6.6.1"), Some("6.7.2")));
    assert_eq!(plugins[0].update, "available");
}

#[tokio::test]
async fn bind_is_installed_as_an_authoritative_server_and_loads_checked_zones() {
    let (dir, h, runner, _) = setup(|c| {
        // BIND is the installed server; PowerDNS is not
        if c.program == "dpkg-query" {
            return if c.args.iter().any(|a| a == "bind9") {
                CommandOutput { success: true, stdout: "install ok installed".into(), stderr: String::new() }
            } else {
                CommandOutput::failed("no packages found")
            };
        }
        CommandOutput::ok()
    });
    // the conflict check sees bind9 as installed, so use a fresh host for the install itself
    let (idir, ih, irunner, _) = setup(|_| CommandOutput::ok());
    let req = StackRequest::Install { component: Component::Bind };
    assert!(matches!(call(&ih, Request::Stack(req)).await, Response::Stack(StackResponse::Installed { .. })));
    let cmds = irunner.commands();
    assert!(cmds.iter().any(|c| c.contains("apt-get install") && c.contains("bind9 bind9-utils")), "{cmds:?}");
    let options = std::fs::read_to_string(idir.path().join("etc/bind/named.conf.options")).unwrap();
    assert!(options.contains("recursion no;") && options.contains("allow-transfer { none; }"), "an open resolver must never ship");
    let local = std::fs::read_to_string(idir.path().join("etc/bind/named.conf.local")).unwrap();
    assert!(local.contains("etc/bind/extrapanel/zones.conf"));
    assert!(cmds.contains(&"systemctl restart named.service".to_string()));

    // zones: checked before they are used, then BIND is told
    let zone =
        DnsRequest::SetZone { zone: "example.com".into(), serial: 2026111901, primary_ns: "ns1.example.com".into(), records: Vec::new() };
    assert!(matches!(call(&h, Request::Dns(zone)).await, Response::Dns(DnsResponse::Done)));
    let cmds = runner.commands();
    let check = cmds.iter().position(|c| c.starts_with("named-checkzone example.com")).expect("zone is checked first");
    let reload = cmds.iter().position(|c| c == "rndc reload example.com").expect("BIND is told");
    assert!(check < reload && cmds.contains(&"rndc reconfig".to_string()));
    assert!(!cmds.iter().any(|c| c.starts_with("pdnsutil")), "PowerDNS tools stay out of it");
    let conf = std::fs::read_to_string(dir.path().join("etc/bind/extrapanel/zones.conf")).unwrap();
    assert!(conf.contains("zone \"example.com\""));
    let Response::Dns(DnsResponse::Status { server, zones, .. }) = call(&h, Request::Dns(DnsRequest::Status)).await else { panic!() };
    assert_eq!((server.as_deref(), zones.as_slice()), (Some("bind"), ["example.com".to_string()].as_slice()));

    // a zone BIND rejects is not kept
    let (_, bad, _, _) = setup(|c| match c.program.as_str() {
        "dpkg-query" if c.args.iter().any(|a| a == "bind9") => {
            CommandOutput { success: true, stdout: "install ok installed".into(), stderr: String::new() }
        }
        "dpkg-query" => CommandOutput::failed("none"),
        "named-checkzone" => CommandOutput::failed("zone example.com/IN: loading from master file failed"),
        _ => CommandOutput::ok(),
    });
    let zone = DnsRequest::SetZone { zone: "example.com".into(), serial: 1, primary_ns: "ns1.example.com".into(), records: Vec::new() };
    assert!(is_err(&call(&bad, Request::Dns(zone)).await));
}

#[tokio::test]
async fn only_one_dns_server_can_own_port_53() {
    let (_d, h, runner, _) = setup(|c| {
        if c.program == "dpkg-query" && c.args.iter().any(|a| a == "pdns-server") {
            CommandOutput { success: true, stdout: "install ok installed".into(), stderr: String::new() }
        } else {
            CommandOutput::ok()
        }
    });
    let r = call(&h, Request::Stack(StackRequest::Install { component: Component::Bind })).await;
    assert!(matches!(r, Response::Error(e) if e.code == "conflict"));
    assert!(!runner.commands().iter().any(|c| c.contains("apt-get install")), "nothing is installed after a refusal");
}
#[tokio::test]
async fn the_install_plan_lists_packages_and_versions_without_changing_anything() {
    let (_d, h, runner, _) = setup(|c| {
        if c.program == "systemd-run" && c.args.iter().any(|a| a == "-s") {
            let out = "NOTE: This is only a simulation!\nInst nginx-common (1.26.3-3 Debian:13/stable [all])\nInst nginx (1.26.3-3 Debian:13/stable [amd64])\nConf nginx (1.26.3-3 Debian:13/stable [amd64])\n";
            CommandOutput { success: true, stdout: out.into(), stderr: String::new() }
        } else {
            CommandOutput::ok()
        }
    });
    let Response::Stack(StackResponse::Plan { packages, .. }) =
        call(&h, Request::Stack(StackRequest::Plan { component: Component::Nginx })).await
    else {
        panic!()
    };
    assert_eq!(packages.iter().map(|p| (p.name.as_str(), p.main)).collect::<Vec<_>>(), [("nginx", true), ("nginx-common", false)]);
    assert_eq!(packages[0].version, "1.26.3-3");
    assert!(runner.commands().iter().all(|c| c.contains(" -s ")), "a plan only simulates: {:?}", runner.commands());

    let Response::Stack(StackResponse::Plan { packages, note }) =
        call(&h, Request::Stack(StackRequest::Plan { component: Component::WpCli })).await
    else {
        panic!()
    };
    assert!(packages.is_empty() && note.is_some());
}

#[tokio::test]
async fn the_install_plan_of_a_second_dns_server_says_it_conflicts() {
    let (_d, h, _r, _) = setup(|c| {
        if c.program == "dpkg-query" && c.args.iter().any(|a| a == "pdns-server") {
            CommandOutput { success: true, stdout: "install ok installed".into(), stderr: String::new() }
        } else {
            CommandOutput::ok()
        }
    });
    let r = call(&h, Request::Stack(StackRequest::Plan { component: Component::Bind })).await;
    assert!(matches!(r, Response::Error(e) if e.code == "conflict"), "a plan must warn before the install fails");
}

#[tokio::test]
async fn a_dns_server_can_be_removed_and_nothing_else_can() {
    let (dir, h, runner, _) = setup(|_| CommandOutput::ok());
    let stub = dir.path().join("etc/systemd/resolved.conf.d/extrapanel-dns.conf");
    std::fs::create_dir_all(stub.parent().unwrap()).unwrap();
    std::fs::write(&stub, "[Resolve]\nDNSStubListener=no\n").unwrap();
    let r = call(&h, Request::Stack(StackRequest::Remove { component: Component::PowerDns })).await;
    assert!(matches!(r, Response::Stack(StackResponse::Removed { .. })), "{r:?}");
    let cmds = runner.commands();
    assert!(cmds.contains(&"systemctl disable --now pdns.service".to_string()));
    assert!(
        cmds.iter().any(|c| c.contains("apt-get remove -y -q --purge pdns-server pdns-backend-sqlite3") && !c.contains("sqlite3 ")
            || c.ends_with("pdns-backend-sqlite3")),
        "{cmds:?}"
    );
    assert!(!stub.exists(), "port 53 goes back to systemd-resolved");
    assert!(cmds.contains(&"systemctl restart systemd-resolved.service".to_string()));

    // nothing but a DNS server can be uninstalled through this door
    for c in [Component::Nginx, Component::Mariadb, Component::Php("8.3".into())] {
        let r = call(&h, Request::Stack(StackRequest::Remove { component: c })).await;
        assert!(matches!(r, Response::Error(e) if e.code == "invalid"));
    }
    let b = call(&h, Request::Stack(StackRequest::Remove { component: Component::Bind })).await;
    assert!(matches!(b, Response::Stack(StackResponse::Removed { .. })));
    assert!(runner.commands().iter().any(|c| c.contains("apt-get remove -y -q --purge bind9 bind9-utils")));
}
