//! The eCash node's JSON-RPC: where it answers and with which login.
//!
//! The node answers RPC on the port Setup already knows for its REST (BitWindow's eCash node serves both on 18302),
//! unless Settings gives another (`l1_rpc`). A login typed in Settings › Node & connection (a node on another computer)
//! is tried first: its user in settings.json, its password in `<app data>/wallet/ecash-login`, readable by this user
//! only. Then the login is looked for the way BitWindow's own `readMainchainConf` does, first match the node accepts:
//! 1. the node's cookie, then `rpcuser`/`rpcpassword` in its `bitcoin.conf`, in the data folder Settings names
//!    (`l1_datadir`), else the eCash default (`~/.ecash`, or `~/Library/Application Support/Ecash` on a Mac);
//! 2. `rpcuser`/`rpcpassword` in BitWindow's `bitwindow-bitcoin.conf`;
//! 3. BitWindow's default login, `user` / `password`. A node that takes it takes it from any program on this computer,
//!    so the screens say so.

use crate::node::Settings;
use crate::rpc::{FreeBankClient, RpcError};
use crate::seed::Chain;
use std::path::{Path, PathBuf};
use serde_json::json;
use std::time::Duration;

#[derive(Clone)]
pub struct Conn {
    /// "http://host:port"
    pub base: String,
    user: String,
    pass: String,
    http: reqwest::Client,
    pub chain: Chain,
    /// The node took BitWindow's default login.
    pub default_login: bool,
    /// The app's folder, where what this wallet has taken from the node is kept (reach.rs); None in tests that don't
    /// need it.
    pub app_dir: Option<PathBuf>,
}

impl Conn {
    #[cfg(test)]
    pub fn for_test(base: &str, chain: Chain) -> Conn {
        Conn {
            base: base.trim_end_matches('/').to_string(),
            user: "user".into(),
            pass: "pass".into(),
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            chain,
            default_login: false,
            app_dir: None,
        }
    }

    /// The same, keeping what it takes under `app_dir`.
    #[cfg(test)]
    pub fn with_app_dir(self, app_dir: &Path) -> Conn {
        Conn { app_dir: Some(app_dir.to_path_buf()), ..self }
    }

    /// The output script of an address on this node's network, worked out here.
    pub fn script_of(&self, address: &str) -> Result<bitcoin::ScriptBuf, String> {
        use std::str::FromStr;
        let net = match self.chain {
            Chain::Main => bitcoin::Network::Bitcoin,
            Chain::Regtest => bitcoin::Network::Regtest,
            Chain::Test => bitcoin::Network::Testnet,
        };
        let a = bitcoin::Address::from_str(address.trim()).map_err(|_| "That isn't an eCash address.")?;
        Ok(a.require_network(net).map_err(|_| "That address is for another network.")?.script_pubkey())
    }

    /// The node itself (chain calls).
    pub fn node(&self) -> FreeBankClient {
        self.client(&self.base.clone())
    }

    /// One of its wallets, by name.
    pub fn wallet(&self, name: &str) -> FreeBankClient {
        self.client(&format!("{}/wallet/{}", self.base, name))
    }

    fn client(&self, url: &str) -> FreeBankClient {
        let mut c = FreeBankClient::with_http(self.http.clone()).with_timeout(Duration::from_secs(60));
        c.configure(url, &self.user, &self.pass);
        c
    }
}

/// The eCash node's own data folder: Settings', else the eCash default.
fn node_dir(s: &Settings) -> PathBuf {
    match &s.l1_datadir {
        Some(d) if !d.trim().is_empty() => PathBuf::from(d.trim()),
        _ if cfg!(target_os = "macos") => crate::node::home().join("Library/Application Support/Ecash"),
        _ => crate::node::home().join(".ecash"),
    }
}

fn bitwindow_conf() -> PathBuf {
    let dir = if cfg!(target_os = "macos") {
        crate::node::home().join("Library/Application Support/bitwindow")
    } else {
        crate::node::home().join(".local/share/bitwindow")
    };
    dir.join("bitwindow-bitcoin.conf")
}

/// `rpcuser` and `rpcpassword` from a Core config, read as the node reads it for the network whose section is
/// `section` ("main", "easynet"): '#' starts a comment anywhere on a line, a value in that network's section
/// (`[easynet]`, or `easynet.rpcuser=`) comes before one at the top, and other networks' are left out. The first of
/// each where it is found.
pub fn conf_login(text: &str, section: &str) -> Option<(String, String)> {
    let mut found: [[Option<String>; 2]; 2] = Default::default(); // [top, section][user, password]
    let mut in_section: Option<String> = None;
    for line in text.lines() {
        let l = line.split('#').next().unwrap_or("").trim();
        if let Some(name) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_section = Some(name.trim().to_string());
            continue;
        }
        let Some((key, v)) = l.split_once('=') else { continue };
        let (sect, key) = match key.trim().split_once('.') {
            Some((sect, key)) => (Some(sect.trim().to_string()), key.trim()),
            None => (in_section.clone(), key.trim()),
        };
        let which = match key {
            "rpcuser" => 0,
            "rpcpassword" => 1,
            _ => continue,
        };
        let level = match sect.as_deref() {
            None => 0,
            Some(n) if n == section => 1,
            Some(_) => continue,
        };
        found[level][which].get_or_insert_with(|| v.trim().to_string());
    }
    let pick = |which: usize| found[1][which].clone().or_else(|| found[0][which].clone());
    let (u, p) = (pick(0)?, pick(1)?);
    (!u.is_empty() && !p.is_empty()).then_some((u, p))
}

/// Where the node keeps its cookie: its data folder, and the folder there a network keeps its files in when it has one
/// of its own (`net_folder`, easynet's; regtest's).
fn cookie_dirs(dir: &Path, net_folder: &str) -> Vec<PathBuf> {
    let mut v = vec![dir.to_path_buf()];
    for f in [net_folder, "regtest"] {
        if !f.is_empty() && !v.contains(&dir.join(f)) {
            v.push(dir.join(f));
        }
    }
    v
}

fn cookie(dir: &Path) -> Option<(String, String)> {
    let c = std::fs::read_to_string(dir.join(".cookie")).ok()?;
    let (u, p) = c.trim().split_once(':')?;
    Some((u.to_string(), p.to_string()))
}

/// Where a typed eCash login's password is kept (owner-only).
pub fn password_path(app_dir: &Path) -> PathBuf {
    app_dir.join("wallet").join("ecash-login")
}

/// Keep (or, with None, forget) the typed login's password, readable by this user only.
pub fn save_password(app_dir: &Path, password: Option<&str>) -> Result<(), String> {
    let p = password_path(app_dir);
    let _ = std::fs::remove_file(&p);
    let Some(pw) = password.filter(|x| !x.is_empty()) else { return Ok(()) };
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    use std::io::Write;
    let mut f = crate::node::install::private_file(&p).map_err(|e| e.to_string())?;
    f.write_all(pw.as_bytes()).map_err(|e| e.to_string())
}

fn typed_login(s: &Settings, app_dir: Option<&Path>) -> Option<(String, String)> {
    let user = s.l1_user.as_deref().map(str::trim).filter(|u| !u.is_empty())?;
    let pw = std::fs::read_to_string(password_path(app_dir?)).ok()?;
    Some((user.to_string(), pw))
}

/// The logins to try, in order, with whether each is BitWindow's default.
fn logins(s: &Settings, app_dir: Option<&Path>) -> Vec<(String, String, bool)> {
    let net = crate::network::current();
    let (folder, section) = net.stack.map_or(("", "main"), |st| (st.folder, st.section));
    logins_from(s, app_dir, &bitwindow_conf(), folder, section)
}

/// The same, with BitWindow's conf at `bitwindow_conf`, for the network whose files are in `net_folder` and whose
/// config section is `section`.
fn logins_from(
    s: &Settings,
    app_dir: Option<&Path>,
    bitwindow_conf: &Path,
    net_folder: &str,
    section: &str,
) -> Vec<(String, String, bool)> {
    let dir = node_dir(s);
    let mut v = Vec::new();
    if let Some((u, p)) = typed_login(s, app_dir) {
        v.push((u, p, false));
    }
    for d in cookie_dirs(&dir, net_folder) {
        if let Some((u, p)) = cookie(&d) {
            v.push((u, p, false));
        }
    }
    for f in [dir.join("bitcoin.conf"), bitwindow_conf.to_path_buf()] {
        if let Some((u, p)) = std::fs::read_to_string(&f).ok().and_then(|t| conf_login(&t, section)) {
            v.push((u, p, false));
        }
    }
    v.push(("user".into(), "password".into(), true));
    // Each login once. BitWindow's conf usually holds the default login itself: say it as such.
    let mut out: Vec<(String, String, bool)> = Vec::new();
    for (u, p, _) in v {
        if !out.iter().any(|o| o.0 == u && o.1 == p) {
            let default_login = u == "user" && p == "password";
            out.push((u, p, default_login));
        }
    }
    out
}

/// The eCash node's RPC address, host:port. RPC is plain HTTP: an https:// address is refused rather than quietly
/// spoken to over http (security review H2).
pub fn rpc_endpoint(s: &Settings) -> Result<String, String> {
    let raw = match &s.l1_rpc {
        Some(r) if !r.trim().is_empty() => r.trim(),
        _ => s.rest.trim(),
    };
    if raw.to_ascii_lowercase().starts_with("https://") {
        return Err("The eCash node's RPC is plain HTTP: enter it as host:port (over a private network or VPN for a node \
                    on another computer), not https://."
            .into());
    }
    let at = crate::node::detect::normalize_endpoint(raw);
    // Read as a URL is (re-review L-D): "[::1]@evil.example" would otherwise look like this computer while the request
    // goes to evil.example. Only host and port, nothing else.
    let bad = || format!("\"{at}\" isn't an eCash node's address: enter host:port.");
    let url = reqwest::Url::parse(&format!("http://{at}")).map_err(|_| bad())?;
    if !url.username().is_empty() || url.password().is_some() || url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err(bad());
    }
    let host = url.host_str().ok_or_else(bad)?;
    Ok(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

/// The host the app's eCash wallet speaks to under `s`, in lower case: rpc_endpoint's (read as a URL is, which lowers a
/// name's case), or the address as written if it can't be read.
fn wallet_host(s: &Settings) -> String {
    match rpc_endpoint(s) {
        Ok(at) => crate::security::host_part(&at).to_string(),
        Err(_) => s.l1_rpc.as_deref().filter(|r| !r.trim().is_empty()).unwrap_or(&s.rest).trim().to_ascii_lowercase(),
    }
}

/// Whether `after` points the app's eCash wallet at another host than `before`: then a login typed for the old host
/// must go (NodeManager::save_settings).
pub fn another_host(before: &Settings, after: &Settings) -> bool {
    wallet_host(before) != wallet_host(after)
}

/// Whether host:port is this computer.
pub fn is_local(at: &str) -> bool {
    let host = crate::security::host_part(at);
    crate::security::is_loopback_host(host)
}

/// The logins offered to the eCash node at `at` (rpc_endpoint), in order, with whether each is BitWindow's default. A node
/// on another computer gets only the typed login.
pub(crate) fn candidates(s: &Settings, app_dir: Option<&Path>, at: &str) -> Vec<(String, String, bool)> {
    if is_local(at) {
        logins(s, app_dir)
    } else {
        typed_login(s, app_dir).map(|(u, p)| vec![(u, p, false)]).unwrap_or_default()
    }
}

/// Connect: the first login the node accepts, and which network it is on. `app_dir` holds a typed login's password.
/// A node on another computer gets only the typed login, never this computer's cookie, confs or BitWindow's (review
/// L3). On eCash's own network, the node must have eCash's pinned block (it might be Bitcoin, or something else).
pub async fn connect(_http: &reqwest::Client, s: &Settings, app_dir: Option<&Path>) -> Result<Conn, String> {
    let at = rpc_endpoint(s)?;
    let base = format!("http://{}", at);
    // Its own client: never through an http_proxy (review H2), whatever the environment says.
    let http = reqwest::Client::builder().no_proxy().build().map_err(|e| e.to_string())?;
    let candidates = candidates(s, app_dir, &at);
    if candidates.is_empty() {
        return Err(format!(
            "The eCash node at {} is on another computer: enter its login in Settings › Network.",
            at
        ));
    }
    for (user, pass, default_login) in candidates {
        let conn = Conn {
            base: base.clone(),
            user,
            pass,
            http: http.clone(),
            chain: Chain::Main,
            default_login,
            app_dir: app_dir.map(Path::to_path_buf),
        };
        match conn.node().call_typed("getblockchaininfo", vec![]).await {
            Ok(info) => {
                let net = crate::network::current();
                let chain = Chain::from_l1_name(info["chain"].as_str().unwrap_or(""))
                    .map_err(|_| format!("The eCash node at {} is on \"{}\", not {}.", at, info["chain"].as_str().unwrap_or("?"), net.l1))?;
                if chain != Chain::Regtest {
                    on_pinned_chain(&conn, &at, &info, net).await?;
                }
                return Ok(Conn { chain, ..conn });
            }
            Err(RpcError::Http(401)) | Err(RpcError::Http(403)) => continue,
            Err(RpcError::Refused(_)) | Err(RpcError::Unreachable(_)) | Err(RpcError::Busy) => {
                return Err(format!("The eCash node isn't answering at {}. Is BitWindow (or your eCash node) running?", at))
            }
            Err(RpcError::Rpc { code: -28, .. }) => return Err("The eCash node is still starting. Try again in a minute.".into()),
            Err(e) => return Err(format!("The eCash node at {} answered: {}", at, e)),
        }
    }
    Err(format!(
        "The eCash node at {} refused every login FreeBank knows. Enter its login in Settings › Network.",
        at
    ))
}

/// The node (`info`, its getblockchaininfo) has `net`'s pinned block: still catching up to it is said as such, not as
/// another chain.
pub(crate) async fn on_pinned_chain(conn: &Conn, at: &str, info: &serde_json::Value, net: &crate::network::Network) -> Result<(), String> {
    if let Some(blocks) = info["blocks"].as_u64().filter(|&b| b < net.pin_height) {
        return Err(format!(
            "The eCash node at {} is still catching up (block {} of at least {}), so FreeBank can't check yet that it's on {}.",
            at, blocks, net.pin_height, net.l1
        ));
    }
    let pinned = conn.node().call_typed("getblockhash", vec![json!(net.pin_height)]).await;
    if pinned.ok().and_then(|h| h.as_str().map(String::from)).as_deref() != Some(net.pin_hash) {
        return Err(format!("The eCash node at {} isn't on {} (it lacks {}'s pinned block).", at, net.l1, net.l1));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own, gone when the test ends, failed or not.
    struct Folder(PathBuf);

    impl Folder {
        fn new(what: &str) -> Folder {
            let d = std::env::temp_dir().join(format!("fb-ecash-{}-{}-{}", what, std::process::id(), rand::random::<u32>()));
            std::fs::create_dir_all(&d).unwrap();
            Folder(d)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_conf_gives_its_login_from_any_section() {
        assert_eq!(conf_login("server=1\nrpcuser=alice\nrpcpassword=s3cret\n", "main"), Some(("alice".into(), "s3cret".into())));
        assert_eq!(conf_login("[main]\nrpcuser = bob\nrpcpassword = pw\n", "main"), Some(("bob".into(), "pw".into())));
        assert_eq!(conf_login("main.rpcuser=c\nmain.rpcpassword=d", "main"), Some(("c".into(), "d".into())));
        // rpcauth alone holds only a hash: nothing to log in with.
        assert_eq!(conf_login("rpcauth=user:abc$def\n", "main"), None);
        assert_eq!(conf_login("rpcuser=x\n", "main"), None);
    }

    /// As the node reads its conf: comments are left out, a commented-out line's login isn't taken, the network's own
    /// section comes before the top, and another network's isn't used.
    #[test]
    fn a_conf_is_read_as_the_node_reads_it() {
        assert_eq!(conf_login("#main.rpcuser=old\nrpcuser=alice\nrpcpassword=pw\n", "main"), Some(("alice".into(), "pw".into())));
        assert_eq!(conf_login("# rpcuser=old\nrpcuser=alice\nrpcpassword=pw\n", "main"), Some(("alice".into(), "pw".into())));
        assert_eq!(conf_login("rpcuser=alice # mine\nrpcpassword=pw#old\n", "main"), Some(("alice".into(), "pw".into())));
        let conf = "rpcuser=top\nrpcpassword=tp\n[easynet]\nrpcuser=e\nrpcpassword=ep\n[main]\nrpcuser=m\nrpcpassword=mp\n";
        assert_eq!(conf_login(conf, "easynet"), Some(("e".into(), "ep".into())));
        assert_eq!(conf_login(conf, "main"), Some(("m".into(), "mp".into())));
        assert_eq!(conf_login(conf, "regtest"), Some(("top".into(), "tp".into())));
        assert_eq!(conf_login("test.rpcuser=t\ntest.rpcpassword=tp\nrpcuser=a\nrpcpassword=b\n", "main"), Some(("a".into(), "b".into())));
        assert_eq!(conf_login("[test]\nrpcuser=t\nrpcpassword=tp\n", "main"), None);
        // The section's user with the top's password, as the node takes each setting on its own.
        assert_eq!(conf_login("rpcpassword=tp\n[easynet]\nrpcuser=e\n", "easynet"), Some(("e".into(), "tp".into())));
    }

    #[test]
    fn the_logins_come_in_bitwindows_order() {
        let dir = Folder::new("logins");
        std::fs::write(dir.0.join(".cookie"), "__cookie__:abc\n").unwrap();
        std::fs::write(dir.0.join("bitcoin.conf"), "rpcuser=user\nrpcpassword=password\n").unwrap();
        let s = Settings { l1_datadir: Some(dir.0.to_string_lossy().into_owned()), ..Settings::default() };
        // BitWindow's conf: this test's own, never the computer's.
        let bw = dir.0.join("bitwindow-bitcoin.conf");
        std::fs::write(&bw, "rpcuser=user\nrpcpassword=password\n").unwrap();
        let l = logins_from(&s, None, &bw, "", "main");
        assert_eq!(l[0], ("__cookie__".into(), "abc".into(), false));
        // The conf's login is BitWindow's default, said as such, and not tried twice.
        assert_eq!(l[1], ("user".into(), "password".into(), true));
        assert_eq!(l.iter().filter(|x| x.0 == "user").count(), 1);
        // BitWindow's conf with another password for "user": both are tried, each once.
        std::fs::write(&bw, "rpcuser=user\nrpcpassword=other\n").unwrap();
        let l = logins_from(&s, None, &bw, "", "main");
        assert_eq!(l.iter().filter(|x| x.0 == "user").count(), 2);
    }

    /// A node of a network whose files are in a folder of their own (easynet's, regtest's) writes its cookie there:
    /// found from the data folder above it, after one at the top.
    #[test]
    fn the_cookie_is_found_in_the_networks_folder() {
        let dir = Folder::new("netcookie");
        let s = Settings { l1_datadir: Some(dir.0.to_string_lossy().into_owned()), ..Settings::default() };
        let none = dir.0.join("no-bitwindow.conf");
        std::fs::create_dir_all(dir.0.join("easynet")).unwrap();
        std::fs::write(dir.0.join("easynet").join(".cookie"), "__cookie__:easy\n").unwrap();
        assert_eq!(logins_from(&s, None, &none, "easynet", "easynet")[0], ("__cookie__".into(), "easy".into(), false));
        assert_ne!(logins_from(&s, None, &none, "", "main")[0].1, "easy", "another network's folder isn't looked in");
        std::fs::create_dir_all(dir.0.join("regtest")).unwrap();
        std::fs::write(dir.0.join("regtest").join(".cookie"), "__cookie__:reg\n").unwrap();
        assert!(logins_from(&s, None, &none, "", "main").iter().any(|l| l.1 == "reg"));
        std::fs::write(dir.0.join(".cookie"), "__cookie__:top\n").unwrap();
        assert_eq!(logins_from(&s, None, &none, "easynet", "easynet")[0].1, "top");
    }

    #[test]
    fn a_typed_login_comes_first_and_its_password_is_this_users_only() {
        let app = Folder::new("typed");
        save_password(&app.0, Some("s3cret")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(password_path(&app.0)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // The node's folder and BitWindow's conf: this test's own, never the computer's.
        let s = Settings { l1_user: Some("alice".into()), l1_datadir: Some(app.0.to_string_lossy().into_owned()), ..Settings::default() };
        let none = app.0.join("no-bitwindow.conf");
        assert_eq!(logins_from(&s, Some(&app.0), &none, "", "main")[0], ("alice".into(), "s3cret".into(), false));
        // Forgotten: back to the usual order.
        save_password(&app.0, Some("")).unwrap();
        assert!(!password_path(&app.0).exists());
        assert_ne!(logins_from(&s, Some(&app.0), &none, "", "main")[0].0, "alice");
    }
}
