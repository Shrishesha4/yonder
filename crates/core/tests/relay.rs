//! Sets up a relay on a real server with systemd. `mise run test-relay` starts one in a container. Without it, this does
//! nothing.
#![cfg(unix)]

use parking_lot::Mutex;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use yonder_core::Source;
use yonder_core::relay::{self, Certificate, Plan};
use yonder_core::ssh::{Hub, Options, QuestionKind};
use zeroize::Zeroizing;

fn on_server(script: &str) -> (bool, String) {
    let name = std::env::var("YONDER_TEST_CONTAINER").unwrap();
    let out = Command::new("docker").args(["exec", &name, "/bin/sh", "-c", script]).output().unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn is(script: &str, wanted: &str) {
    assert_eq!(on_server(script).1, wanted, "{script}");
}

#[test]
fn sets_up_a_relay() {
    let Some(config) = std::env::var_os("YONDER_TEST_RELAY").map(PathBuf::from) else { return };
    let (asked, wrong) = (Arc::new(Mutex::new(0)), Arc::new(Mutex::new(false)));
    let (count, no) = (asked.clone(), wrong.clone());
    let hub = Hub::new(
        Options { config: Some(config), reuse: true, ..Default::default() },
        Arc::new(move |question| {
            assert_eq!(question.kind, QuestionKind::Sudo);
            *count.lock() += 1;
            (!*no.lock()).then(|| Zeroizing::new("right password".to_string()))
        }),
    );
    let (ada, bob) = (Source::ssh("ada"), Source::ssh("bob"));
    let mut plan = Plan {
        name: "relay.example".into(),
        port: 443,
        certificate: Certificate::Own,
        limit: Some(3_000_000),
        firewall: true,
        password: "a-made-up-word".into(),
    };
    let found = relay::look(&hub, &ada, 443).unwrap();
    assert_eq!((found.problem, found.there, found.busy), (None, false, None));
    let program = relay::program(&found.processor).expect("build/relay has it");

    // Where nothing may be changed, nothing is, and the same goes for a person who doesn't give the password.
    hub.locks.set([ada.clone()]);
    assert!(relay::set_up(&hub, &ada, &plan, &program, &|_| {}).unwrap_err().to_string().contains("read-only"));
    hub.locks.set([]);
    *wrong.lock() = true;
    let refused = relay::set_up(&hub, &ada, &plan, &program, &|_| {}).unwrap_err();
    assert!(refused.to_string().contains("cancelled"), "{refused}");
    is("ls /etc/yonder-relay /usr/local/bin/iroh-relay 2>&1 | grep -c 'No such'", "2");
    is("ls -d /tmp/tmp.* 2>/dev/null | wc -l", "0");
    *wrong.lock() = false;
    *asked.lock() = 0;

    let said = Mutex::new(Vec::new());
    relay::set_up(&hub, &ada, &plan, &program, &|text| said.lock().push(text.to_string())).unwrap();
    assert_eq!(*asked.lock(), 1, "one password is enough");
    for step in ["Sending the program, 0 %", "Putting the program in place", "Opening the ports", "Starting it"] {
        assert!(said.lock().iter().any(|s| s == step), "{step} in {:?}", said.lock());
    }
    is("systemctl is-active yonder-relay; systemctl is-enabled yonder-relay", "active\nenabled");
    is("stat -c '%a %U' /etc/yonder-relay/password", "600 root");
    is("cat /etc/yonder-relay/password", "IROH_RELAY_ACCESS_TOKEN=a-made-up-word");
    is("ls -d /tmp/tmp.* 2>/dev/null | wc -l", "0");
    let ask =
        "curl -sS --cacert /root/ca/root.pem --resolve relay.example:443:127.0.0.1 -o /dev/null -w '%{http_code}'";
    is(&format!("{ask} https://relay.example/ping"), "200");
    // The ports are open now, and will be after a restart.
    let rules = "grep -cE 'dport (443|7842) -j ACCEPT'";
    is(&format!("iptables -S INPUT | {rules}"), "2");
    is(
        &format!("{rules} /etc/iptables/rules.v4; iptables-restore --test /etc/iptables/rules.v4 && echo valid"),
        "2\nvalid",
    );
    is("iptables -S INPUT | tail -1 | grep -c REJECT", "1");

    // Someone who may be the administrator without a password sets it up again, with other settings.
    let found = relay::look(&hub, &bob, 443).unwrap();
    assert_eq!((found.problem, found.there, found.busy), (None, true, None));
    (plan.password, plan.limit) = ("another-made-up-word".into(), None);
    relay::set_up(&hub, &bob, &plan, &program, &|_| {}).unwrap();
    assert_eq!(*asked.lock(), 1);
    is("grep -c another /etc/yonder-relay/password; grep -c bytes_per_second /etc/yonder-relay/relay.toml", "1\n0");
    is(&format!("iptables -S INPUT | {rules}; {rules} /etc/iptables/rules.v4"), "2\n2");

    // Something else on the port, and a server where it can't start
    on_server(
        "systemctl stop yonder-relay; systemd-run -q --unit other openssl s_server -accept 443 -nocert; sleep 0.5",
    );
    assert_eq!(relay::look(&hub, &bob, 443).unwrap().busy, Some(443));
    let why = relay::set_up(&hub, &bob, &plan, &program, &|_| {}).unwrap_err().to_string();
    assert_eq!(why, "bob: It doesn't run: Address already in use (os error 98)");
}
