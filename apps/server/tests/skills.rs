//! Skills: the space's library, turning skills on per agent, and agents saving their own.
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

use std::path::PathBuf;
use std::time::Duration;

use axum::http::StatusCode;
use common::{TestApp, is_state, test_app};
use serde_json::{Value, json};
use tuttofare_server::agents::tools;

fn home(app: &TestApp, agent: &str) -> PathBuf {
    app.dir.path().join("agents").join(agent).join("home")
}

fn skill_file(app: &TestApp, agent: &str, name: &str) -> PathBuf {
    home(app, agent).join(format!(".pi/agent/skills/{name}/SKILL.md"))
}

/// Waits until the agent's fake pi has received `count` extension commands.
async fn wait_for_commands(app: &TestApp, agent: &str, count: usize) -> Vec<String> {
    let path = home(app, agent).join("commands");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let commands: Vec<String> = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        if commands.len() >= count {
            return commands;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "only {} commands",
            commands.len()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn wait_for_file(path: &std::path::Path, check: impl Fn(Option<&str>) -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let text = std::fs::read_to_string(path).ok();
        if check(text.as_deref()) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{} is {text:?}",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn create_skill(app: &TestApp, name: &str) -> Value {
    let (status, skill) = app
        .call(
            "POST",
            &app.s("/skills"),
            Some(json!({
                "name": name,
                "description": "Deploy the app. Use when asked to ship.",
                "body": "# Deploy\n\nRun `make deploy`.",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{skill}");
    skill
}

#[tokio::test]
async fn people_write_skills_and_turn_them_on_per_agent() {
    let app = test_app().await;
    let id = app.create_agent().await;
    app.wait_for(&id, is_state("running")).await;

    let skill = create_skill(&app, "deploy").await;
    let skill_id = skill["id"].as_str().unwrap();
    assert!(skill["created_by_user_id"].is_string());
    assert_eq!(skill["created_by_agent_id"], Value::Null);
    // Not turned on yet: nothing is written.
    assert!(!skill_file(&app, &id, "deploy").exists());

    let (_, listed) = app.call("GET", &app.s("/skills"), None).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);

    let path = format!("/api/v1/agents/{id}/skills");
    let (status, set) = app
        .call("PUT", &path, Some(json!({"skill_ids": [skill_id]})))
        .await;
    assert_eq!(status, StatusCode::OK, "{set}");
    assert_eq!(set["skill_ids"], json!([skill_id]));
    let file = skill_file(&app, &id, "deploy");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "---\nname: deploy\ndescription: \"Deploy the app. Use when asked to ship.\"\n---\n\n\
         # Deploy\n\nRun `make deploy`.\n"
    );
    // The running agent reloads rather than restarting.
    assert_eq!(wait_for_commands(&app, &id, 1).await, ["/tuttofare-reload"]);
    let (_, agent) = app.call("GET", &format!("/api/v1/agents/{id}"), None).await;
    assert_eq!(agent["status"]["restarts"], 0);

    // Edits reach the file at once; renames move it.
    let (status, updated) = app
        .call(
            "PATCH",
            &format!("/api/v1/skills/{skill_id}"),
            Some(json!({"name": "ship", "body": "Run `make ship`."})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert!(!file.exists());
    assert!(
        std::fs::read_to_string(skill_file(&app, &id, "ship"))
            .unwrap()
            .ends_with("\n\nRun `make ship`.\n")
    );
    wait_for_commands(&app, &id, 2).await;

    // A restart writes them again.
    app.call("POST", &format!("/api/v1/agents/{id}/stop"), None)
        .await;
    std::fs::remove_dir_all(home(&app, &id).join(".pi/agent/skills")).unwrap();
    app.call("POST", &format!("/api/v1/agents/{id}/start"), None)
        .await;
    app.wait_for(&id, is_state("running")).await;
    assert!(skill_file(&app, &id, "ship").exists());

    let (status, _) = app
        .call("DELETE", &format!("/api/v1/skills/{skill_id}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!skill_file(&app, &id, "ship").exists());
    let (_, set) = app.call("GET", &path, None).await;
    assert_eq!(set["skill_ids"], json!([]));
}

#[tokio::test]
async fn skill_fields_are_checked() {
    let app = test_app().await;
    create_skill(&app, "deploy").await;
    let (status, problem) = app
        .call(
            "POST",
            &app.s("/skills"),
            Some(json!({"name": "deploy", "description": "Again.", "body": "x"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "skill_name_taken");
    for (name, description, body) in [
        ("Deploy Now", "d", "b"),
        ("ok", "  ", "b"),
        ("ok", "d", ""),
        ("a--b", "d", "b"),
    ] {
        let (status, problem) = app
            .call(
                "POST",
                &app.s("/skills"),
                Some(json!({"name": name, "description": description, "body": body})),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {problem}");
        assert_eq!(problem["code"], "invalid_skill");
    }

    let id = app.create_agent().await;
    let (status, problem) = app
        .call(
            "PUT",
            &format!("/api/v1/agents/{id}/skills"),
            Some(json!({"skill_ids": ["nope"]})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "unknown_skill");
    let (status, _) = app
        .call("PATCH", "/api/v1/skills/nope", Some(json!({"body": "x"})))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Starts an agent tool call that may wait for a person; await the handle for its answer.
fn start_tool(app: &TestApp, agent: &str, call: &Value) -> tokio::task::JoinHandle<Value> {
    let (agents, agent, call) = (app.agents.clone(), agent.to_owned(), call.to_string());
    tokio::spawn(async move { tools::run(&agents, &agent, &call).await })
}

/// Waits for the question Tuttofare asks a person in `agent`'s conversation, answers `choice`, and
/// returns the question.
async fn answer_question(app: &TestApp, agent: &str, choice: &str) -> Value {
    let own = |request: &Value| request["id"].as_str().unwrap().starts_with("tuttofare-");
    let status = app
        .wait_for(agent, |status| {
            status["pending_input"]
                .as_array()
                .is_some_and(|requests| requests.iter().any(own))
        })
        .await;
    let question = status["status"]["pending_input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|request| own(request))
        .unwrap()
        .clone();
    let path = format!(
        "/api/v1/agents/{agent}/input/{}",
        question["id"].as_str().unwrap()
    );
    let (status, problem) = app
        .call("POST", &path, Some(json!({"value": choice})))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{problem}");
    question
}

#[tokio::test]
async fn agents_save_their_own_skills_once_approved() {
    let app = test_app().await;
    let id = app.create_agent().await;
    app.wait_for(&id, is_state("running")).await;

    // The call comes from the agent's pi, as a tool call the server answers once a person approves.
    app.call(
        "POST",
        &format!("/api/v1/agents/{id}/messages"),
        Some(json!({"message": "save-skill"})),
    )
    .await;
    let question = answer_question(&app, &id, "Approve").await;
    assert_eq!(
        question["title"],
        "Scout wants to save the skill “weather-report”"
    );
    assert_eq!(question["options"], json!(["Approve", "Deny"]));
    assert!(
        question["message"]
            .as_str()
            .unwrap()
            .contains("Check the forecast")
    );
    let file = skill_file(&app, &id, "weather-report");
    wait_for_file(&file, |text| {
        text.is_some_and(|text| text.contains("Check the forecast"))
    })
    .await;
    wait_for_commands(&app, &id, 1).await;

    let (_, listed) = app.call("GET", &app.s("/skills"), None).await;
    let skill = &listed[0];
    assert_eq!(skill["name"], "weather-report");
    assert_eq!(skill["created_by_agent_id"], id.as_str());
    assert_eq!(skill["always_allowed_at"], Value::Null);
    let (_, set) = app
        .call("GET", &format!("/api/v1/agents/{id}/skills"), None)
        .await;
    assert_eq!(set["skill_ids"], json!([skill["id"]]));

    // Saving again under its name replaces it, again once approved; a denial changes nothing.
    let save = |body: &str| {
        json!({"tool": "save_skill", "params": {
            "name": "weather-report",
            "description": "Write the weather report.",
            "body": body,
        }})
    };
    let call = start_tool(&app, &id, &save("Ten paragraphs."));
    let question = answer_question(&app, &id, "Deny").await;
    assert_eq!(
        question["title"],
        "Scout wants to change the skill “weather-report”"
    );
    let answer = call.await.unwrap();
    assert_eq!(answer["ok"], false, "{answer}");
    assert!(!std::fs::read_to_string(&file).unwrap().contains("Ten"));
    let call = start_tool(&app, &id, &save("Three lines, no more."));
    answer_question(&app, &id, "Approve").await;
    let answer = call.await.unwrap();
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["result"]["outcome"], "updated");
    wait_for_file(&file, |text| {
        text.is_some_and(|text| text.contains("no more"))
    })
    .await;

    // Another agent sees it but cannot change or delete it, nor a person's skill; nobody is asked.
    let other = app.create_agent().await;
    let answer = tools::run(&app.agents, &other, &save("Mine now.").to_string()).await;
    assert_eq!(answer["ok"], false, "{answer}");
    create_skill(&app, "deploy").await;
    let delete = json!({"tool": "delete_skill", "params": {"name": "deploy"}}).to_string();
    let answer = tools::run(&app.agents, &other, &delete).await;
    assert_eq!(answer["ok"], false, "{answer}");
    let list = json!({"tool": "list_skills", "params": {}}).to_string();
    let answer = tools::run(&app.agents, &other, &list).await;
    assert_eq!(
        answer["result"],
        json!([
            {"name": "deploy", "description": "Deploy the app. Use when asked to ship.", "enabled": false, "saved_by_you": false},
            {"name": "weather-report", "description": "Write the weather report.", "enabled": false, "saved_by_you": false},
        ])
    );

    let call = start_tool(
        &app,
        &id,
        &json!({"tool": "delete_skill", "params": {"name": "weather-report"}}),
    );
    let question = answer_question(&app, &id, "Approve").await;
    assert_eq!(
        question["title"],
        "Scout wants to delete the skill “weather-report”"
    );
    let answer = call.await.unwrap();
    assert_eq!(answer["ok"], true, "{answer}");
    wait_for_file(&file, |text| text.is_none()).await;
}

/// pi settling (here after a reply) closes its own dialogs, not a question Tuttofare asked meanwhile.
#[tokio::test]
async fn questions_stay_open_when_pi_settles() {
    let app = test_app().await;
    let id = app.create_agent().await;
    app.wait_for(&id, is_state("running")).await;
    let call = start_tool(
        &app,
        &id,
        &json!({"tool": "save_skill", "params": {
            "name": "weather-report",
            "description": "Write the weather report.",
            "body": "Three lines.",
        }}),
    );
    let asked = app
        .wait_for(&id, |status| {
            status["pending_input"]
                .as_array()
                .is_some_and(|requests| !requests.is_empty())
        })
        .await;
    let before = asked["status"]["settled_at"].clone();

    app.call(
        "POST",
        &format!("/api/v1/agents/{id}/messages"),
        Some(json!({"message": "hello"})),
    )
    .await;
    app.wait_for(&id, |status| status["settled_at"] != before)
        .await;

    let question = answer_question(&app, &id, "Approve").await;
    assert_eq!(
        question["title"],
        "Scout wants to save the skill “weather-report”"
    );
    let answer = call.await.unwrap();
    assert_eq!(answer["ok"], true, "{answer}");
}

#[tokio::test]
async fn skill_uses_wait_for_a_person_unless_always_allowed() {
    let app = test_app().await;
    let id = app.create_agent().await;
    app.wait_for(&id, is_state("running")).await;
    let skill = create_skill(&app, "deploy").await;
    let skill_id = skill["id"].as_str().unwrap().to_owned();
    app.call(
        "PUT",
        &format!("/api/v1/agents/{id}/skills"),
        Some(json!({"skill_ids": [skill_id]})),
    )
    .await;
    let request = json!({"tool": "request_skill_use", "params": {"name": "deploy"}});

    // Allow lets this use through and asks again next time.
    let call = start_tool(&app, &id, &request);
    let question = answer_question(&app, &id, "Allow").await;
    assert_eq!(question["title"], "Scout wants to use the skill “deploy”");
    assert_eq!(
        question["message"],
        "Deploy the app. Use when asked to ship."
    );
    assert_eq!(
        question["options"],
        json!(["Allow", "Always allow", "Deny"])
    );
    assert_eq!(call.await.unwrap()["result"], json!({"allowed": true}));

    // Only the offered choices count.
    let call = start_tool(&app, &id, &request);
    let own = app
        .wait_for(&id, |status| {
            status["pending_input"]
                .as_array()
                .is_some_and(|q| !q.is_empty())
        })
        .await;
    let path = format!(
        "/api/v1/agents/{id}/input/{}",
        own["status"]["pending_input"][0]["id"].as_str().unwrap()
    );
    let (status, problem) = app
        .call("POST", &path, Some(json!({"value": "Sure"})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "invalid_answer");
    answer_question(&app, &id, "Deny").await;
    assert_eq!(call.await.unwrap()["result"], json!({"allowed": false}));

    // Always allow lets every later use through without asking, until a person takes it back.
    let call = start_tool(&app, &id, &request);
    answer_question(&app, &id, "Always allow").await;
    assert_eq!(call.await.unwrap()["result"], json!({"allowed": true}));
    let (_, listed) = app.call("GET", &app.s("/skills"), None).await;
    assert!(listed[0]["always_allowed_at"].is_i64());
    let answer = tools::run(&app.agents, &id, &request.to_string()).await;
    assert_eq!(answer["result"], json!({"allowed": true}));
    let (status, skill) = app
        .call(
            "PATCH",
            &format!("/api/v1/skills/{skill_id}"),
            Some(json!({"always_allowed": false})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{skill}");
    assert_eq!(skill["always_allowed_at"], Value::Null);

    // A question nobody answers before the agent stops counts as a denial.
    let call = start_tool(&app, &id, &request);
    app.wait_for(&id, |status| {
        status["pending_input"]
            .as_array()
            .is_some_and(|q| !q.is_empty())
    })
    .await;
    app.call("POST", &format!("/api/v1/agents/{id}/stop"), None)
        .await;
    assert_eq!(call.await.unwrap()["result"], json!({"allowed": false}));

    // Skills not turned on for the agent are refused outright.
    let other = json!({"tool": "request_skill_use", "params": {"name": "nope"}}).to_string();
    let answer = tools::run(&app.agents, &id, &other).await;
    assert_eq!(answer["ok"], false, "{answer}");
}

#[tokio::test]
async fn subagents_ask_in_their_own_conversation() {
    let app = test_app().await;
    let parent = app.create_agent().await;
    app.wait_for(&parent, is_state("running")).await;
    let skill = create_skill(&app, "deploy").await;
    app.call(
        "PUT",
        &format!("/api/v1/agents/{parent}/skills"),
        Some(json!({"skill_ids": [skill["id"]]})),
    )
    .await;
    // A sub-agent gets its parent's skills.
    let spawned = tools::run(
        &app.agents,
        &parent,
        &json!({"tool": "spawn_subagent", "params": {"task": "Ship it", "prompt": "slow"}})
            .to_string(),
    )
    .await;
    let child = spawned["result"]["id"].as_str().unwrap().to_owned();
    app.wait_for(&child, is_state("running")).await;
    let request = json!({"tool": "request_skill_use", "params": {"name": "deploy"}});

    // The question is the sub-agent's, so it outlives its parent's runs and ends with its own.
    let call = start_tool(&app, &child, &request);
    let question = answer_question(&app, &child, "Allow").await;
    assert_eq!(question["title"], "Ship it wants to use the skill “deploy”");
    assert_eq!(call.await.unwrap()["result"], json!({"allowed": true}));
    let (_, parent_agent) = app
        .call("GET", &format!("/api/v1/agents/{parent}"), None)
        .await;
    assert_eq!(parent_agent["status"]["pending_input"], json!([]));

    let call = start_tool(&app, &child, &request);
    app.wait_for(&child, |status| {
        status["pending_input"]
            .as_array()
            .is_some_and(|q| !q.is_empty())
    })
    .await;
    app.call("POST", &format!("/api/v1/agents/{child}/stop"), None)
        .await;
    assert_eq!(call.await.unwrap()["result"], json!({"allowed": false}));
}

#[tokio::test]
async fn aborting_withdraws_pending_skill_questions() {
    let app = test_app().await;
    let id = app.create_agent().await;
    app.wait_for(&id, is_state("running")).await;
    let skill = create_skill(&app, "deploy").await;
    app.call(
        "PUT",
        &format!("/api/v1/agents/{id}/skills"),
        Some(json!({"skill_ids": [skill["id"]]})),
    )
    .await;
    let pending = |status: &Value| {
        status["pending_input"]
            .as_array()
            .is_some_and(|q| q.len() == 2)
    };

    // pi cannot stop while it waits on these, so stopping the run answers them with a denial.
    let use_call = start_tool(
        &app,
        &id,
        &json!({"tool": "request_skill_use", "params": {"name": "deploy"}}),
    );
    let save_call = start_tool(
        &app,
        &id,
        &json!({"tool": "save_skill", "params": {"name": "notes", "description": "Notes.", "body": "Write them."}}),
    );
    app.wait_for(&id, pending).await;
    let (status, _) = app
        .call("POST", &format!("/api/v1/agents/{id}/abort"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(use_call.await.unwrap()["result"], json!({"allowed": false}));
    assert_eq!(save_call.await.unwrap()["ok"], false);
    let agent = app
        .wait_for(&id, |status| status["pending_input"] == json!([]))
        .await;
    assert_eq!(agent["status"]["state"], "running");
    let (_, listed) = app.call("GET", &app.s("/skills"), None).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);

    // Questions asked after the abort are asked as usual.
    let call = start_tool(
        &app,
        &id,
        &json!({"tool": "request_skill_use", "params": {"name": "deploy"}}),
    );
    answer_question(&app, &id, "Allow").await;
    assert_eq!(call.await.unwrap()["result"], json!({"allowed": true}));
}
