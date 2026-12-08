use std::path::PathBuf;

use hololive_scripttest::{Cmd, Harness, Output, executable, exists, fails, path, read, write};

struct BotFixture {
    script: PathBuf,
    bin: PathBuf,
    poison: PathBuf,
}

impl BotFixture {
    fn new(h: &Harness) -> Self {
        let tmp = h.temp_dir();
        let module = tmp.join("repo/hololive/hololive-kakao-bot-go");
        let f = Self {
            script: module.join("scripts/bot.sh"),
            bin: tmp.join("fakebin"),
            poison: tmp.join("env-command-executed"),
        };
        let bot = read(path("hololive/hololive-api/scripts/bot.sh"));
        executable(
            &f.script,
            bot.strip_prefix("#!/usr/bin/env bash\n").unwrap_or(&bot),
        );
        write(
            tmp.join("repo/scripts/deploy/lib/compose-env.sh"),
            read(path("scripts/deploy/lib/compose-env.sh")),
        );
        write(module.join("bin/bot"), "");
        write(
            module.join(".env"),
            format!(
                "IRIS_BASE_URL=http://127.0.0.1:3000\nHOLODEX_API_KEY=test-key\nCACHE_HOST=127.0.0.1\nPOISON=$(touch {})\n",
                f.poison.display()
            ),
        );
        executable(
            f.bin.join("podman"),
            r#"case "${1:-}" in ps) exit 0 ;; *) exit 1 ;; esac
"#,
        );
        f
    }

    fn run(&self, h: &Harness, args: &[&str]) -> Output {
        h.bash(
            &Cmd::new(r#"exec "$@""#)
                .arg(&self.script)
                .args(args)
                .bin(&self.bin),
        )
    }
}

#[test]
fn env_loader_treats_env_as_literal_data() {
    let h = Harness::new();
    let f = BotFixture::new(&h);
    let out = f.run(&h, &["start"]);
    fails("bot start with command substitution in .env", &out);
    assert!(!exists(&f.poison), ".env command substitution was executed");
    assert!(
        out.stderr.contains("command substitution"),
        "bot start did not report the command substitution: {out}"
    );
}

#[test]
fn rejects_unknown_arguments_before_loading_env() {
    for command in ["start", "restart"] {
        let h = Harness::new();
        let out = BotFixture::new(&h).run(&h, &[command, "--unknown-option"]);
        fails(&format!("{command} --unknown-option"), &out);
        assert!(
            out.stdout.contains("Unknown argument: --unknown-option"),
            "{command} did not reject the unknown argument: {out}"
        );
        assert!(
            !out.stderr.contains("command substitution"),
            "{command} loaded .env before rejecting the argument: {out}"
        );
    }
}
