//! Agents' computers (`src/computers.rs`) on the Docker provider, with `tests/fixtures/fake-docker`
//! standing in for docker.
#![cfg(unix)]
#![allow(
    clippy::tests_outside_test_module,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_assert_message,
    reason = "integration tests: clippy.toml's in-test exemptions only reach `#[cfg(test)]` code"
)]

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::{TestApp, is_state, open_screen, serve, status_of, test_app};
use serde_json::{Value, json};
use tuttofare_server::agents::tools;

async fn tool(app: &TestApp, agent: &str, name: &str, params: Value) -> Value {
    let call = json!({"tool": name, "params": params});
    tools::run(&app.agents, agent, &call.to_string()).await
}

fn docker_log(app: &TestApp) -> Vec<String> {
    std::fs::read_to_string(app.docker_state.join("log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn computer_extension(app: &TestApp, agent: &str) -> std::path::PathBuf {
    app.dir
        .path()
        .join("agents")
        .join(agent)
        .join("home/.pi/agent/extensions/tuttofare-computer.ts")
}

async fn give_computer(app: &TestApp, agent: &str, body: Value) -> Value {
    let (status, computer) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer"),
            Some(body),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{computer}");
    computer
}

#[tokio::test]
async fn lists_providers() {
    let app = test_app().await;
    let (status, providers) = app.call("GET", &app.s("/computer-providers"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(providers[0]["kind"], "docker");
    assert_eq!(providers[0]["available"], true);
    assert_eq!(providers[0]["default_image"], "ubuntu:24.04");

    std::fs::create_dir_all(&app.docker_state).unwrap();
    std::fs::write(app.docker_state.join("down"), "").unwrap();
    let (_, providers) = app.call("GET", &app.s("/computer-providers"), None).await;
    assert_eq!(providers[0]["available"], false);
    assert!(
        providers[0]["detail"]
            .as_str()
            .unwrap()
            .contains("Cannot connect")
    );
    let agent = app.create_agent().await;
    let (status, problem) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer"),
            Some(json!({"provider": "docker"})),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(problem["code"], "computer_unavailable");
}

#[tokio::test]
async fn wakes_and_sleeps() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    let path = format!("/api/v1/agents/{agent}/computer");
    let (_, none) = app.call("GET", &path, None).await;
    assert_eq!(none["computer"], Value::Null);

    let computer = give_computer(&app, &agent, json!({"provider": "docker"})).await;
    assert_eq!(computer["state"], "asleep");
    assert_eq!(computer["image"], "ubuntu:24.04");
    assert_eq!(computer["auto_sleep_minutes"], 15);
    // Nothing exists on the provider until the first wake.
    assert_eq!(docker_log(&app), Vec::<String>::new());

    let (status, problem) = app
        .call("POST", &path, Some(json!({"provider": "docker"})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "computer_exists");

    let (status, awake) = app.call("POST", &format!("{path}/wake"), None).await;
    assert_eq!(status, StatusCode::OK, "{awake}");
    assert_eq!(awake["state"], "awake");
    assert!(awake["last_active_at"].is_i64());
    let name = format!("tuttofare-computer-{}", computer["id"].as_str().unwrap());
    assert_eq!(
        docker_log(&app),
        [
            format!("create {name} ubuntu:24.04 sleep infinity"),
            format!("start {name}")
        ]
    );

    let (_, asleep) = app.call("POST", &format!("{path}/sleep"), None).await;
    assert_eq!(asleep["state"], "asleep");
    let (_, fetched) = app.call("GET", &path, None).await;
    assert_eq!(fetched["computer"]["state"], "asleep");

    // Waking again reuses the box.
    app.call("POST", &format!("{path}/wake"), None).await;
    assert_eq!(
        docker_log(&app)[2..],
        [format!("stop {name}"), format!("start {name}")]
    );

    // A box stopped behind Tuttofare's back shows as asleep.
    std::fs::write(
        app.docker_state
            .join("containers")
            .join(&name)
            .join("running"),
        "false\n",
    )
    .unwrap();
    let (_, fetched) = app.call("GET", &path, None).await;
    assert_eq!(fetched["computer"]["state"], "asleep");

    let (status, _) = app.call("DELETE", &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!app.docker_state.join("containers").join(&name).exists());
    assert!(
        docker_log(&app)
            .iter()
            .any(|line| line == &format!("volume rm {name}-home"))
    );
    let (_, none) = app.call("GET", &path, None).await;
    assert_eq!(none["computer"], Value::Null);
}

#[tokio::test]
async fn gives_running_agents_their_tools() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    app.wait_for(&agent, is_state("running")).await;
    let extension = computer_extension(&app, &agent);
    assert!(!extension.exists());

    give_computer(&app, &agent, json!({"provider": "docker"})).await;
    app.wait_for(&agent, is_state("running")).await;
    let source = std::fs::read_to_string(&extension).unwrap();
    assert!(source.contains("computer_run"));

    app.call("DELETE", &format!("/api/v1/agents/{agent}/computer"), None)
        .await;
    app.wait_for(&agent, is_state("running")).await;
    assert!(!extension.exists());
}

#[tokio::test]
async fn agents_use_their_computer() {
    let app = test_app().await;
    let agent = app.create_agent().await;

    let answer = tool(&app, &agent, "computer_run", json!({"command": "echo hi"})).await;
    assert_eq!(
        answer,
        json!({"ok": false, "error": "This agent has no computer."})
    );

    give_computer(&app, &agent, json!({"provider": "docker"})).await;
    // The first command wakes the computer.
    let answer = tool(
        &app,
        &agent,
        "computer_run",
        json!({"command": "echo hello; echo oops >&2; exit 3"}),
    )
    .await;
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["result"]["stdout"], "hello\n");
    assert_eq!(answer["result"]["stderr"], "oops\n");
    assert_eq!(answer["result"]["exit_code"], 3);
    assert_eq!(answer["result"]["timed_out"], false);
    let (_, computer) = app
        .call("GET", &format!("/api/v1/agents/{agent}/computer"), None)
        .await;
    assert_eq!(computer["computer"]["state"], "awake");

    // Paths are arguments, never shell code.
    let path = "notes/$(touch pwned).txt";
    let answer = tool(
        &app,
        &agent,
        "computer_write_file",
        json!({"path": path, "content": "line one\n"}),
    )
    .await;
    assert_eq!(answer["result"]["bytes_written"], 9, "{answer}");
    let answer = tool(&app, &agent, "computer_read_file", json!({"path": path})).await;
    assert_eq!(answer["result"]["content"], "line one\n", "{answer}");
    assert_eq!(answer["result"]["truncated"], false);
    let root = std::fs::read_dir(app.docker_state.join("containers"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("root");
    assert!(!root.join("pwned").exists());

    let answer = tool(
        &app,
        &agent,
        "computer_read_file",
        json!({"path": "missing"}),
    )
    .await;
    assert_eq!(answer["ok"], false);
    assert!(
        answer["error"]
            .as_str()
            .unwrap()
            .starts_with("Could not read the file")
    );

    let answer = tool(&app, &agent, "computer_sleep", json!({})).await;
    assert_eq!(answer["result"]["state"], "asleep", "{answer}");
    // And the next command wakes it again.
    let answer = tool(&app, &agent, "computer_run", json!({"command": "pwd"})).await;
    assert!(
        answer["result"]["stdout"]
            .as_str()
            .unwrap()
            .ends_with("/root\n"),
        "{answer}"
    );
}

#[tokio::test]
async fn idle_computers_go_to_sleep() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    let path = format!("/api/v1/agents/{agent}/computer");
    give_computer(
        &app,
        &agent,
        json!({"provider": "docker", "auto_sleep_minutes": 5}),
    )
    .await;
    app.call("POST", &format!("{path}/wake"), None).await;
    // Recently used: stays awake.
    assert_eq!(app.computers.sweep().await.unwrap(), 0);

    let idle_since = |minutes: i64| {
        let db = app.db.clone();
        async move {
            sqlx::query("UPDATE computers SET last_active_at = $1")
                .bind(tuttofare_server::time::now_millis() - minutes * 60_000)
                .execute(db.pool())
                .await
                .unwrap();
        }
    };
    idle_since(4).await;
    assert_eq!(app.computers.sweep().await.unwrap(), 0);
    idle_since(6).await;
    assert_eq!(app.computers.sweep().await.unwrap(), 1);
    let (_, computer) = app.call("GET", &path, None).await;
    assert_eq!(computer["computer"]["state"], "asleep");

    // 0 keeps it awake.
    let (status, updated) = app
        .call("PATCH", &path, Some(json!({"auto_sleep_minutes": 0})))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["auto_sleep_minutes"], 0);
    app.call("POST", &format!("{path}/wake"), None).await;
    idle_since(60 * 24).await;
    assert_eq!(app.computers.sweep().await.unwrap(), 0);

    let (status, problem) = app
        .call("PATCH", &path, Some(json!({"auto_sleep_minutes": -1})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "invalid_auto_sleep");
}

#[tokio::test]
async fn validates_and_cleans_up() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    let path = format!("/api/v1/agents/{agent}/computer");
    let (status, problem) = app
        .call(
            "POST",
            &path,
            Some(json!({"provider": "docker", "image": "--privileged"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "invalid_image");
    let (status, _) = app
        .call("POST", &path, Some(json!({"provider": "firecracker"})))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, problem) = app.call("POST", &format!("{path}/wake"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "no_computer");

    let computer = give_computer(
        &app,
        &agent,
        json!({"provider": "docker", "image": "debian:13"}),
    )
    .await;
    assert_eq!(computer["image"], "debian:13");
    app.call("POST", &format!("{path}/wake"), None).await;
    let name = format!("tuttofare-computer-{}", computer["id"].as_str().unwrap());
    assert!(app.docker_state.join("containers").join(&name).exists());

    // Deleting the agent removes its box.
    let (status, _) = app
        .call("DELETE", &format!("/api/v1/agents/{agent}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!app.docker_state.join("containers").join(&name).exists());
    let (status, _) = app.call("GET", &path, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn shows_the_desktop_screen() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let app = test_app().await;
    let address = serve(&app).await;
    let origin = "http://127.0.0.1:8888";
    let agent = app.create_agent().await;
    let path = format!("/api/v1/agents/{agent}/computer");

    let error = open_screen(&app, address, &agent, origin)
        .await
        .unwrap_err();
    assert_eq!(status_of(&error), StatusCode::CONFLICT, "no computer yet");

    // A computer on a plain image has no screen.
    give_computer(&app, &agent, json!({"provider": "docker"})).await;
    let error = open_screen(&app, address, &agent, origin)
        .await
        .unwrap_err();
    assert_eq!(status_of(&error), StatusCode::CONFLICT);
    app.call("DELETE", &path, None).await;

    // The desktop image is built once, as soon as the computer is made.
    let computer = give_computer(
        &app,
        &agent,
        json!({"provider": "docker", "image": "tuttofare-desktop"}),
    )
    .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !docker_log(&app)
        .iter()
        .any(|line| line.starts_with("build "))
    {
        assert!(tokio::time::Instant::now() < deadline, "no image build");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let tag = docker_log(&app)
        .iter()
        .find_map(|line| line.strip_prefix("build ").map(str::to_owned))
        .unwrap();
    assert!(tag.starts_with("tuttofare-desktop:"), "{tag}");
    let context = std::fs::read_to_string(app.docker_state.join("images").join(&tag)).unwrap();
    assert_eq!(
        context.lines().collect::<Vec<_>>(),
        [
            "Dockerfile",
            "drive.mjs",
            "record.mjs",
            "tuttofare-desktop",
            "tuttofare-screen"
        ]
    );

    let error = open_screen(&app, address, &agent, "https://evil.example")
        .await
        .unwrap_err();
    assert_eq!(status_of(&error), StatusCode::FORBIDDEN);

    // Opening the screen wakes the box; the desktop image keeps its own command.
    let mut screen = open_screen(&app, address, &agent, origin).await.unwrap();
    let name = format!("tuttofare-computer-{}", computer["id"].as_str().unwrap());
    let create = docker_log(&app)
        .into_iter()
        .find(|line| line.starts_with(&format!("create {name}")))
        .unwrap();
    assert_eq!(create, format!("create {name} {tag}"));
    screen
        .send(Message::Binary(b"RFB 003.008\n".to_vec().into()))
        .await
        .unwrap();
    let echoed = screen.next().await.unwrap().unwrap();
    assert_eq!(echoed.into_data().as_ref(), b"RFB 003.008\n");

    // An open screen keeps the box awake.
    sqlx::query("UPDATE computers SET last_active_at = 0, auto_sleep_minutes = 1")
        .execute(app.db.pool())
        .await
        .unwrap();
    assert_eq!(app.computers.sweep().await.unwrap(), 0);
    screen.close(None).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        sqlx::query("UPDATE computers SET last_active_at = 0")
            .execute(app.db.pool())
            .await
            .unwrap();
        if app.computers.sweep().await.unwrap() == 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the box never slept"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn put_boat_key(app: &TestApp, key: &str) {
    let (status, providers) = app
        .call(
            "PUT",
            &app.s("/computer-providers/boat/key"),
            Some(json!({"key": key})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{providers}");
    assert_eq!(boat_info(&providers)["connection"], "api_key");
}

fn boat_info(providers: &Value) -> Value {
    providers
        .as_array()
        .unwrap()
        .iter()
        .find(|provider| provider["kind"] == "boat")
        .cloned()
        .unwrap()
}

#[tokio::test]
async fn boat_needs_the_persons_key() {
    let app = test_app().await;
    let (_, providers) = app.call("GET", &app.s("/computer-providers"), None).await;
    let boat = boat_info(&providers);
    assert_eq!(boat["available"], false);
    assert_eq!(boat["screen"], "embed");
    assert_eq!(boat["default_image"], "ubuntu");
    assert_eq!(boat["connection"], "missing");
    assert_eq!(boat["default"], false);
    let agent = app.create_agent().await;
    let (status, problem) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer"),
            Some(json!({"provider": "boat"})),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(problem["code"], "computer_unavailable");

    // A key boat refuses is not kept.
    let (status, problem) = app
        .call(
            "PUT",
            &app.s("/computer-providers/boat/key"),
            Some(json!({"key": "boat_wrong"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "invalid_key");
    assert!(
        problem["detail"].as_str().unwrap().contains("refused"),
        "{problem}"
    );
    let (_, providers) = app.call("GET", &app.s("/computer-providers"), None).await;
    assert_eq!(boat_info(&providers)["connection"], "missing");

    put_boat_key(&app, common::fake_boat::KEY).await;
    let (_, providers) = app.call("GET", &app.s("/computer-providers"), None).await;
    let boat = boat_info(&providers);
    assert_eq!(boat["available"], true, "{boat}");
    assert_eq!(boat["detail"], "person@boat.test");

    // Docker takes no key.
    let (status, _) = app
        .call(
            "PUT",
            &app.s("/computer-providers/docker/key"),
            Some(json!({"key": "x"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, providers) = app
        .call(
            "DELETE",
            &app.s("/computer-providers/boat/connection"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let boat = boat_info(&providers);
    assert_eq!(boat["connection"], "missing");
    assert_eq!(boat["available"], false);
}

#[tokio::test]
async fn the_boat_key_is_not_an_ordinary_secret() {
    let app = test_app().await;
    put_boat_key(&app, common::fake_boat::KEY).await;
    let (_, secrets) = app.call("GET", &app.s("/secrets"), None).await;
    assert_eq!(secrets["secrets"], json!([]));
    for method in ["PUT", "DELETE"] {
        let (status, problem) = app
            .call(
                method,
                &app.s("/secrets/BOAT_API_KEY"),
                Some(json!({"value": "boat_other"})),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{method}");
        assert_eq!(problem["code"], "managed_secret");
    }
    let (_, providers) = app.call("GET", &app.s("/computer-providers"), None).await;
    assert_eq!(boat_info(&providers)["available"], true);
}

#[tokio::test]
async fn new_computers_use_the_chosen_provider() {
    let app = test_app().await;
    let default_of = |providers: &Value| {
        providers
            .as_array()
            .unwrap()
            .iter()
            .filter(|provider| provider["default"] == true)
            .map(|provider| provider["kind"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let (_, providers) = app.call("GET", &app.s("/computer-providers"), None).await;
    assert_eq!(default_of(&providers), ["docker"]);

    // boat cannot be chosen before it works.
    let (status, problem) = app
        .call(
            "PUT",
            &app.s("/computer-providers/default"),
            Some(json!({"provider": "boat"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "computer_unavailable");

    put_boat_key(&app, common::fake_boat::KEY).await;
    let (status, providers) = app
        .call(
            "PUT",
            &app.s("/computer-providers/default"),
            Some(json!({"provider": "boat"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{providers}");
    assert_eq!(default_of(&providers), ["boat"]);

    let agent = app.create_agent().await;
    let computer = give_computer(&app, &agent, json!({})).await;
    assert_eq!(computer["provider"], "boat");

    // Without the key, new computers fall back to a provider that works.
    let (_, providers) = app
        .call(
            "DELETE",
            &app.s("/computer-providers/boat/connection"),
            None,
        )
        .await;
    assert_eq!(default_of(&providers), ["docker"]);
}

#[tokio::test]
async fn agents_never_see_the_boat_key() {
    let app = test_app().await;
    put_boat_key(&app, common::fake_boat::KEY).await;
    let agent = app.create_agent().await;
    app.wait_for(&agent, is_state("running")).await;
    let home = app.dir.path().join("agents").join(&agent).join("home");
    assert_eq!(
        std::fs::read_to_string(home.join("boat-key"))
            .unwrap()
            .trim(),
        ""
    );
}

#[tokio::test]
async fn agents_use_a_boat_computer() {
    let app = test_app().await;
    put_boat_key(&app, common::fake_boat::KEY).await;
    let agent = app.create_agent().await;
    let path = format!("/api/v1/agents/{agent}/computer");
    let computer = give_computer(&app, &agent, json!({"provider": "boat"})).await;
    assert_eq!(computer["image"], "ubuntu");
    assert_eq!(computer["screen"], "embed");
    // People can take over its screen, but its screen tools come later: the box has no helper.
    let screen = tool(
        &app,
        &agent,
        "screen",
        json!({"action": "browser_snapshot"}),
    )
    .await;
    assert_eq!(screen["ok"], false, "{screen}");
    assert!(
        app.boat.log().is_empty(),
        "nothing is made before first use"
    );

    let answer = tool(
        &app,
        &agent,
        "computer_run",
        json!({"command": "echo hello; echo oops >&2; exit 3"}),
    )
    .await;
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["result"]["stdout"], "hello\n");
    assert_eq!(answer["result"]["stderr"], "oops\n");
    assert_eq!(answer["result"]["exit_code"], 3);
    let log = app.boat.log();
    assert_eq!(log.len(), 1, "{log:?}");
    let create: Value =
        serde_json::from_str(log[0].split_once(' ').unwrap().1.split_once(' ').unwrap().1).unwrap();
    assert_eq!(create["noEnv"], true);
    assert_eq!(create["ttlSeconds"], Value::Null);
    assert_eq!(create["labels"]["tuttofare.agent"], agent);
    assert!(create.get("from").is_none(), "{create}");
    assert!(
        app.boat
            .commands()
            .iter()
            .all(|command| command.starts_with("sudo -n -H -- sh -c ")),
        "commands run as root"
    );
    let (_, fetched) = app.call("GET", &path, None).await;
    assert_eq!(fetched["computer"]["state"], "awake");

    // Content goes in through staged standard input; paths stay data.
    let file = "notes/$(touch pwned) it's.txt";
    let content = "line one\nwith 'quotes' and $HOME\n";
    let answer = tool(
        &app,
        &agent,
        "computer_write_file",
        json!({"path": file, "content": content}),
    )
    .await;
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(
        std::fs::read_to_string(app.boat.home.join(file)).unwrap(),
        content
    );
    assert!(!app.boat.home.join("pwned").exists());
    let answer = tool(&app, &agent, "computer_read_file", json!({"path": file})).await;
    assert_eq!(answer["result"]["content"], content, "{answer}");

    let (status, desktop) = app.call("POST", &format!("{path}/desktop"), None).await;
    assert_eq!(status, StatusCode::OK, "{desktop}");
    assert!(
        desktop["url"]
            .as_str()
            .unwrap()
            .starts_with("https://desktop.boat.test/")
    );

    let answer = tool(&app, &agent, "computer_sleep", json!({})).await;
    assert_eq!(answer["result"]["state"], "asleep", "{answer}");
    assert_eq!(app.boat.state("bx_1").as_deref(), Some("archived"));
    let answer = tool(
        &app,
        &agent,
        "computer_run",
        json!({"command": "echo back"}),
    )
    .await;
    assert_eq!(answer["result"]["stdout"], "back\n", "{answer}");
    assert_eq!(app.boat.log().last().unwrap(), "resume bx_1");

    let (status, _) = app.call("DELETE", &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(app.boat.log().last().unwrap(), "delete bx_1");
    assert_eq!(app.boat.state("bx_1"), None);
}

#[tokio::test]
async fn boat_computers_start_from_saved_snapshots() {
    let app = test_app().await;
    put_boat_key(&app, common::fake_boat::KEY).await;
    let agent = app.create_agent().await;
    give_computer(
        &app,
        &agent,
        json!({"provider": "boat", "image": "my-template"}),
    )
    .await;
    let (status, _) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer/wake"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        app.boat.log()[0].contains(r#""from":"my-template""#),
        "{:?}",
        app.boat.log()
    );
}

#[tokio::test]
async fn docker_computers_have_no_desktop_url() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    give_computer(&app, &agent, json!({"provider": "docker"})).await;
    let (status, problem) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer/desktop"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "no_desktop_url");
}

#[tokio::test]
async fn a_box_that_never_started_is_still_removed() {
    let app = test_app().await;
    let path = |agent: &str| format!("/api/v1/agents/{agent}/computer");
    let made = |app: &TestApp| {
        std::fs::read_dir(app.docker_state.join("containers")).map_or(0, Iterator::count)
    };

    // `docker create` works but the first start fails: the box exists all the same.
    for delete_agent in [false, true] {
        let agent = app.create_agent().await;
        give_computer(&app, &agent, json!({"provider": "docker"})).await;
        std::fs::write(app.docker_state.join("no-start"), "").unwrap();
        let (status, _) = app
            .call("POST", &format!("{}/wake", path(&agent)), None)
            .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        std::fs::remove_file(app.docker_state.join("no-start")).unwrap();
        assert_eq!(made(&app), 1);

        let target = if delete_agent {
            format!("/api/v1/agents/{agent}")
        } else {
            path(&agent)
        };
        let (status, _) = app.call("DELETE", &target, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(made(&app), 0, "deleting {target} left the box");
    }
}

#[tokio::test]
async fn a_wake_waiting_on_a_deletion_makes_no_box() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    let path = format!("/api/v1/agents/{agent}/computer");
    give_computer(&app, &agent, json!({"provider": "docker"})).await;
    app.call("POST", &format!("{path}/wake"), None).await;
    let made = || std::fs::read_dir(app.docker_state.join("containers")).map_or(0, Iterator::count);
    assert_eq!(made(), 1);

    // The deletion holds the computer while `docker rm` runs; a wake asked for meanwhile waits.
    std::fs::write(app.docker_state.join("slow-rm"), "").unwrap();
    let wake = format!("{path}/wake");
    let (deleted, woken, ()) = tokio::join!(
        app.call("DELETE", &path, None),
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            app.call("POST", &wake, None).await
        },
        async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            std::fs::remove_file(app.docker_state.join("slow-rm")).unwrap();
        },
    );
    assert_eq!(deleted.0, StatusCode::NO_CONTENT);
    assert_eq!(woken.0, StatusCode::CONFLICT, "{}", woken.1);
    assert_eq!(made(), 0);
}

#[tokio::test]
async fn first_wakes_at_once_make_one_boat_box() {
    let app = test_app().await;
    put_boat_key(&app, common::fake_boat::KEY).await;
    let agent = app.create_agent().await;
    let path = format!("/api/v1/agents/{agent}/computer");
    give_computer(&app, &agent, json!({"provider": "boat"})).await;

    let wake = format!("{path}/wake");
    let (first, second) =
        tokio::join!(app.call("POST", &wake, None), app.call("POST", &wake, None));
    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    assert_eq!(second.0, StatusCode::OK, "{}", second.1);
    let made: Vec<String> = app
        .boat
        .log()
        .into_iter()
        .filter(|line| line.starts_with("create "))
        .collect();
    assert_eq!(made.len(), 1, "{made:?}");

    let (status, _) = app.call("DELETE", &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        app.boat
            .log()
            .iter()
            .any(|line| line.starts_with("delete ")),
        "{:?}",
        app.boat.log()
    );
}
