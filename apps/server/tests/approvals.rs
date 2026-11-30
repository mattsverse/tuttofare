//! Changes agents ask to make to their triggers wait for an owner of the space (`src/approvals.rs`).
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

use axum::http::StatusCode;
use common::{TestApp, is_state, test_app};
use serde_json::{Value, json};
use tuttofare_server::agents::tools;

async fn tool(app: &TestApp, agent: &str, call: Value) -> Value {
    tools::run(&app.agents, agent, &call.to_string()).await
}

fn pending_id(answer: &Value) -> String {
    assert_eq!(answer["result"]["status"], "pending_approval", "{answer}");
    answer["result"]["approval_id"].as_str().unwrap().to_owned()
}

async fn decide(
    app: &TestApp,
    id: &str,
    decision: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    app.call("POST", &format!("/api/v1/approvals/{id}/{decision}"), body)
        .await
}

async fn triggers_of(app: &TestApp, agent: &str) -> Vec<Value> {
    let (_, triggers) = app
        .call("GET", &format!("/api/v1/agents/{agent}/triggers"), None)
        .await;
    triggers.as_array().unwrap().clone()
}

async fn pending(app: &TestApp) -> Vec<Value> {
    let (status, approvals) = app.call("GET", &app.s("/approvals"), None).await;
    assert_eq!(status, StatusCode::OK, "{approvals}");
    approvals.as_array().unwrap().clone()
}

/// The text of the prompt the agent's fake pi received last, once there are `count`.
async fn nth_prompt(app: &TestApp, agent: &str, count: usize) -> String {
    let prompts = app.wait_for_prompts(agent, count).await;
    prompts[count - 1]["message"].as_str().unwrap().to_owned()
}

async fn running_agent(app: &TestApp) -> String {
    let id = app.create_agent().await;
    app.wait_for(&id, is_state("running")).await;
    id
}

fn schedule(name: &str) -> Value {
    json!({"tool": "create_schedule", "params": {"name": name, "message": "ping", "schedule": "0 9 * * *"}})
}

#[tokio::test]
async fn rejections_save_nothing_and_tell_the_agent() {
    let app = test_app().await;
    let id = running_agent(&app).await;

    let asked = pending_id(&tool(&app, &id, schedule("Digest")).await);
    let (status, rejected) = decide(
        &app,
        &asked,
        "reject",
        Some(json!({"reason": "  Not on weekends. "})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rejected}");
    assert_eq!(rejected["status"], "rejected");
    assert_eq!(rejected["reason"], "Not on weekends.");
    assert_eq!(triggers_of(&app, &id).await, Vec::<Value>::new());
    assert_eq!(pending(&app).await, Vec::<Value>::new());
    let told = nth_prompt(&app, &id, 1).await;
    assert!(
        told.starts_with(&format!("[approval {asked} rejected]\n")),
        "{told}"
    );
    assert!(told.contains("create the schedule “Digest”"), "{told}");
    assert!(
        told.contains("Their reason: “Not on weekends.” Nothing changed."),
        "{told}"
    );

    // Decided is final: it cannot be approved after all.
    let (status, problem) = decide(&app, &asked, "approve", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "approval_not_pending");
    assert_eq!(triggers_of(&app, &id).await, Vec::<Value>::new());

    // The agent sees the decision among its requests.
    let listed = tool(&app, &id, json!({"tool": "list_approvals", "params": {}})).await;
    assert_eq!(listed["result"][0]["id"], asked.as_str());
    assert_eq!(listed["result"][0]["status"], "rejected");

    // Approving tells it too.
    let asked = pending_id(&tool(&app, &id, schedule("Digest")).await);
    let (status, approved) = decide(&app, &asked, "approve", None).await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["webhook_url"], Value::Null);
    let trigger = triggers_of(&app, &id).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let told = nth_prompt(&app, &id, 2).await;
    assert!(
        told.starts_with(&format!("[approval {asked} approved]\n")),
        "{told}"
    );
    assert!(told.contains(&trigger), "{told}");
}

#[tokio::test]
async fn newer_requests_replace_pending_ones_and_agents_withdraw_theirs() {
    let app = test_app().await;
    let id = app.create_agent().await;
    let other = app.create_agent().await;

    let first = pending_id(&tool(&app, &id, schedule("Digest")).await);
    // Asking again for the same trigger replaces the request; another name does not.
    let second = tool(&app, &id, schedule("digest")).await;
    assert_eq!(second["result"]["replaced"], json!([first]));
    let second = pending_id(&second);
    let third = pending_id(&tool(&app, &id, schedule("Report")).await);
    let ids: Vec<Value> = pending(&app)
        .await
        .iter()
        .map(|a| a["id"].clone())
        .collect();
    assert_eq!(ids, vec![json!(second), json!(third)]);
    let (status, _) = decide(&app, &first, "approve", None).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Only the agent that asked can withdraw it.
    let foreign = tool(
        &app,
        &other,
        json!({"tool": "withdraw_approval", "params": {"id": third}}),
    )
    .await;
    assert_eq!(foreign["ok"], false, "{foreign}");
    let withdrawn = tool(
        &app,
        &id,
        json!({"tool": "withdraw_approval", "params": {"id": third}}),
    )
    .await;
    assert_eq!(
        withdrawn["result"]["withdrawn"],
        third.as_str(),
        "{withdrawn}"
    );
    let (status, _) = decide(&app, &third, "approve", None).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Changes to an existing trigger replace each other too.
    decide(&app, &second, "approve", None).await;
    let trigger = triggers_of(&app, &id).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let update = |params: Value| {
        let mut params = params;
        params["id"] = json!(trigger);
        json!({"tool": "update_schedule", "params": params})
    };
    let rename = pending_id(&tool(&app, &id, update(json!({"name": "Daily"}))).await);
    let replaced = tool(&app, &id, update(json!({"schedule": "0 8 * * *"}))).await;
    assert_eq!(replaced["result"]["replaced"], json!([rename]));
    decide(&app, &pending_id(&replaced), "approve", None).await;
    let saved = &triggers_of(&app, &id).await[0];
    assert_eq!(saved["name"], "digest");
    assert_eq!(saved["schedule"], "0 8 * * *");
}

#[tokio::test]
async fn only_owners_decide() {
    let app = test_app().await;
    let id = app.create_agent().await;
    let (_, invite) = app
        .call("POST", &app.s("/invites"), Some(json!({"role": "member"})))
        .await;
    let member = app
        .sign_up(invite["url"].as_str().unwrap(), "m@example.com")
        .await;
    let asked = pending_id(&tool(&app, &id, schedule("Digest")).await);

    let (status, listed) = app
        .call_as(&member, "GET", &app.s("/approvals"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed[0]["id"], asked.as_str());
    for decision in ["approve", "reject"] {
        let (status, problem) = app
            .call_as(
                &member,
                "POST",
                &format!("/api/v1/approvals/{asked}/{decision}"),
                Some(json!({})),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        assert_eq!(problem["code"], "owners_only");
    }
    assert_eq!(triggers_of(&app, &id).await, Vec::<Value>::new());

    // Someone outside the space does not see it at all.
    let (status, _) = app
        .call_as(
            "",
            "POST",
            &format!("/api/v1/approvals/{asked}/approve"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn changes_apply_only_to_the_trigger_as_it_was() {
    let app = test_app().await;
    let id = running_agent(&app).await;
    let (_, created) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{id}/triggers"),
            Some(json!({"name": "Ping", "kind": "schedule", "message": "ping", "schedule": "0 9 * * *"})),
        )
        .await;
    let trigger = created["trigger"]["id"].as_str().unwrap().to_owned();

    let asked = pending_id(
        &tool(
            &app,
            &id,
            json!({"tool": "delete_schedule", "params": {"id": trigger}}),
        )
        .await,
    );
    let shown = &pending(&app).await[0];
    assert_eq!(shown["action"], "delete");
    assert_eq!(
        shown["fields"][1],
        json!({"label": "Name", "before": "Ping", "after": null})
    );

    // The person changes it meanwhile, without approval: the agent's request no longer applies.
    let (status, _) = app
        .call(
            "PATCH",
            &format!("/api/v1/triggers/{trigger}"),
            Some(json!({"message": "pong"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, failed) = decide(&app, &asked, "approve", None).await;
    assert_eq!(status, StatusCode::OK, "{failed}");
    assert_eq!(failed["approval"]["status"], "failed");
    assert!(
        failed["approval"]["reason"]
            .as_str()
            .unwrap()
            .contains("changed"),
        "{failed}"
    );
    assert_eq!(triggers_of(&app, &id).await.len(), 1);
    let told = nth_prompt(&app, &id, 1).await;
    assert!(
        told.starts_with(&format!("[approval {asked} failed]\n")),
        "{told}"
    );
}

#[tokio::test]
async fn agents_propose_webhooks_and_never_see_their_urls() {
    let app = test_app().await;
    let id = running_agent(&app).await;

    let asked = tool(
        &app,
        &id,
        json!({"tool": "create_webhook", "params": {"name": "CI", "message": "A build finished."}}),
    )
    .await;
    assert_eq!(asked["result"].get("webhook_url"), None);
    let asked = pending_id(&asked);
    let shown = &pending(&app).await[0];
    assert_eq!(shown["summary"], "create the webhook “CI”");
    assert!(shown["note"].as_str().unwrap().contains("URL"));
    let (_, approved) = decide(&app, &asked, "approve", None).await;
    let url = approved["webhook_url"].as_str().unwrap();
    let token = url.rsplit_once('/').unwrap().1;
    let told = nth_prompt(&app, &id, 1).await;
    assert!(!told.contains(token), "{told}");

    let webhook = triggers_of(&app, &id).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let paused = tool(
        &app,
        &id,
        json!({"tool": "update_webhook", "params": {"id": webhook, "enabled": false, "message": "CI"}}),
    )
    .await;
    decide(&app, &pending_id(&paused), "approve", None).await;
    let saved = &triggers_of(&app, &id).await[0];
    assert_eq!(saved["enabled"], false);
    assert_eq!(saved["message"], "CI");

    let deleted = tool(
        &app,
        &id,
        json!({"tool": "delete_webhook", "params": {"id": webhook}}),
    )
    .await;
    decide(&app, &pending_id(&deleted), "approve", None).await;
    assert_eq!(triggers_of(&app, &id).await, Vec::<Value>::new());
    let (status, _) = app
        .post_anonymous(&format!("/api/v1/hooks/{token}"), "text/plain", "x")
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn stopped_agents_hear_decisions_when_they_start() {
    let app = test_app().await;
    let id = running_agent(&app).await;
    let (status, _) = app
        .call("POST", &format!("/api/v1/agents/{id}/stop"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    app.wait_for(&id, is_state("stopped")).await;

    let first = pending_id(&tool(&app, &id, schedule("Digest")).await);
    let second = pending_id(&tool(&app, &id, schedule("Report")).await);
    decide(&app, &first, "reject", Some(json!({"reason": "No."}))).await;
    decide(&app, &second, "approve", None).await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(app.prompts(&id), Vec::<Value>::new());

    app.call("POST", &format!("/api/v1/agents/{id}/start"), None)
        .await;
    let first_told = nth_prompt(&app, &id, 1).await;
    assert!(
        first_told.starts_with(&format!("[approval {first} rejected]\n")),
        "{first_told}"
    );
    let second_told = nth_prompt(&app, &id, 2).await;
    assert!(
        second_told.starts_with(&format!("[approval {second} approved]\n")),
        "{second_told}"
    );
    // Told once: starting again does not repeat them.
    app.call("POST", &format!("/api/v1/agents/{id}/stop"), None)
        .await;
    app.call("POST", &format!("/api/v1/agents/{id}/start"), None)
        .await;
    app.wait_for(&id, is_state("running")).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(app.prompts(&id).len(), 2);
}

#[tokio::test]
async fn lost_deliveries_are_retried_when_the_agent_runs_again() {
    let app = test_app().await;
    let id = running_agent(&app).await;
    app.call("POST", &format!("/api/v1/agents/{id}/stop"), None)
        .await;
    app.wait_for(&id, is_state("stopped")).await;
    let asked = pending_id(&tool(&app, &id, schedule("Digest")).await);
    let (status, _) = decide(&app, &asked, "reject", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // A delivery that claimed it and never finished, cut off by a server restart just now. The
    // next server releases such claims as it starts.
    sqlx::query("UPDATE approvals SET notifying_at = $1 WHERE id = $2")
        .bind(tuttofare_server::time::now_millis())
        .bind(&asked)
        .execute(app.db.pool())
        .await
        .unwrap();
    app.agents.resume_all().await.unwrap();
    app.call("POST", &format!("/api/v1/agents/{id}/start"), None)
        .await;
    let told = nth_prompt(&app, &id, 1).await;
    assert!(
        told.starts_with(&format!("[approval {asked} rejected]\n")),
        "{told}"
    );

    // A decision not delivered yet reaches an agent that restarts by itself after a crash.
    let second = pending_id(&tool(&app, &id, schedule("Report")).await);
    sqlx::query(
        "UPDATE approvals SET status = 'rejected', notice = '[approval x rejected]\nNo.' WHERE id = $1",
    )
    .bind(&second)
    .execute(app.db.pool())
    .await
    .unwrap();
    app.call(
        "POST",
        &format!("/api/v1/agents/{id}/messages"),
        Some(json!({"message": "crash"})),
    )
    .await;
    let told = nth_prompt(&app, &id, 3).await;
    assert_eq!(told, "[approval x rejected]\nNo.");
}

#[tokio::test]
async fn queued_decisions_count_once_the_agent_has_them() {
    let app = test_app().await;
    let id = running_agent(&app).await;
    let read = pending_id(&tool(&app, &id, schedule("Digest")).await);
    let dropped = pending_id(&tool(&app, &id, schedule("Report")).await);
    // Both went into the queue of a busy process. It read the first; a crash dropped the second.
    for (approval, text) in [(&read, "read"), (&dropped, "dropped")] {
        sqlx::query(
            "UPDATE approvals SET status = 'rejected', notice = $1, queued_at = 1 WHERE id = $2",
        )
        .bind(format!("[approval {approval} rejected]\n{text}"))
        .bind(approval)
        .execute(app.db.pool())
        .await
        .unwrap();
    }
    let history = [
        json!({"role": "user", "content": [{"type": "text", "text": format!("[approval {read} rejected]\nread")}]}),
    ];
    // Queued to the process that just came up, not before it: not this check's to settle.
    tuttofare_server::approvals::confirm_queued(&app.db, &id, 1, Some(&[]))
        .await
        .unwrap();
    let queued: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM approvals WHERE agent_id = $1 AND queued_at = 1")
            .bind(&id)
            .fetch_one(app.db.pool())
            .await
            .unwrap();
    assert_eq!(queued, 2);
    tuttofare_server::approvals::confirm_queued(
        &app.db,
        &id,
        tuttofare_server::time::now_millis(),
        Some(&history),
    )
    .await
    .unwrap();
    let state = |approval: String| {
        let db = app.db.clone();
        async move {
            sqlx::query_as::<_, (Option<i64>, Option<i64>)>(
                "SELECT notified_at, queued_at FROM approvals WHERE id = $1",
            )
            .bind(approval)
            .fetch_one(db.pool())
            .await
            .unwrap()
        }
    };
    let (notified, queued) = state(read.clone()).await;
    assert!(notified.is_some() && queued.is_none());
    assert_eq!(state(dropped.clone()).await, (None, None));

    // The dropped one goes out again once a process runs; the read one does not.
    sqlx::query("UPDATE approvals SET queued_at = 1 WHERE id = $1")
        .bind(&dropped)
        .execute(app.db.pool())
        .await
        .unwrap();
    app.call(
        "POST",
        &format!("/api/v1/agents/{id}/messages"),
        Some(json!({"message": "crash"})),
    )
    .await;
    let told = nth_prompt(&app, &id, 2).await;
    assert_eq!(told, format!("[approval {dropped} rejected]\ndropped"));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(app.prompts(&id).len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn many_approvals_at_once_all_apply() {
    let app = test_app().await;
    let id = app.create_agent().await;
    let mut asked = Vec::new();
    for n in 0..32 {
        asked.push(pending_id(
            &tool(&app, &id, schedule(&format!("Job {n}"))).await,
        ));
    }
    // Each on its own task, so they really run at once.
    let tasks: Vec<_> = asked
        .iter()
        .map(|approval| {
            let (router, cookie) = (app.router.clone(), app.cookie.clone());
            let path = format!("/api/v1/approvals/{approval}/approve");
            tokio::spawn(async move {
                use tower::ServiceExt;
                let request = common::json_request("POST", &path, None, &cookie);
                let response = router.oneshot(request).await.unwrap();
                let status = response.status();
                let bytes = http_body_util::BodyExt::collect(response.into_body())
                    .await
                    .unwrap()
                    .to_bytes();
                (
                    status,
                    serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
                )
            })
        })
        .collect();
    for task in tasks {
        let (status, body) = task.await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["approval"]["status"], "approved", "{body}");
    }
    assert_eq!(triggers_of(&app, &id).await.len(), 32);
}

#[tokio::test]
async fn a_notice_is_claimed_for_one_delivery_only() {
    let app = test_app().await;
    let id = app.create_agent().await;
    let asked = pending_id(&tool(&app, &id, schedule("Digest")).await);
    sqlx::query("UPDATE approvals SET status = 'rejected', notice = 'x' WHERE id = $1")
        .bind(&asked)
        .execute(app.db.pool())
        .await
        .unwrap();
    let claim = || tuttofare_server::approvals::claim_notice(&app.db, &asked);
    assert!(claim().await.unwrap());
    assert!(!claim().await.unwrap(), "claimed already");
    // Another delivery queued it and let go of its claim: a stale list must not send it again.
    sqlx::query("UPDATE approvals SET notifying_at = NULL, queued_at = 1 WHERE id = $1")
        .bind(&asked)
        .execute(app.db.pool())
        .await
        .unwrap();
    assert!(!claim().await.unwrap(), "queued already");
}

#[tokio::test]
async fn queued_decisions_count_as_read_when_a_run_settles() {
    let app = test_app().await;
    let id = running_agent(&app).await;
    let read = pending_id(&tool(&app, &id, schedule("Digest")).await);
    let waiting = pending_id(&tool(&app, &id, schedule("Report")).await);
    for approval in [&read, &waiting] {
        sqlx::query(
            "UPDATE approvals SET status = 'rejected', notice = $1, queued_at = 1 WHERE id = $2",
        )
        .bind(format!("[approval {approval} rejected]\nNo."))
        .bind(approval)
        .execute(app.db.pool())
        .await
        .unwrap();
    }
    // The agent takes the first from its queue and settles; the fake pi's history then has it.
    app.call(
        "POST",
        &format!("/api/v1/agents/{id}/messages"),
        Some(json!({"message": format!("[approval {read} rejected]")})),
    )
    .await;
    let state = |approval: String| {
        let db = app.db.clone();
        async move {
            sqlx::query_as::<_, (Option<i64>, Option<i64>)>(
                "SELECT notified_at, queued_at FROM approvals WHERE id = $1",
            )
            .bind(approval)
            .fetch_one(db.pool())
            .await
            .unwrap()
        }
    };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while state(read.clone()).await.0.is_none() {
        assert!(tokio::time::Instant::now() < deadline, "never confirmed");
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    // The other may still be in the queue: it stays queued, and nothing is sent again.
    assert_eq!(state(waiting.clone()).await, (None, Some(1)));
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(app.prompts(&id).len(), 1);
}

#[tokio::test]
async fn queued_decisions_count_as_read_even_if_compacted_away() {
    let app = test_app().await;
    let id = running_agent(&app).await;
    let read = pending_id(&tool(&app, &id, schedule("Digest")).await);
    sqlx::query(
        "UPDATE approvals SET status = 'rejected', notice = 'x', queued_at = 1 WHERE id = $1",
    )
    .bind(&read)
    .execute(app.db.pool())
    .await
    .unwrap();
    // The agent takes it in, then a compaction drops it before the run settles.
    app.call(
        "POST",
        &format!("/api/v1/agents/{id}/messages"),
        Some(json!({"message": format!("compact [approval {read} rejected]")})),
    )
    .await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let notified: Option<i64> =
            sqlx::query_scalar("SELECT notified_at FROM approvals WHERE id = $1")
                .bind(&read)
                .fetch_one(app.db.pool())
                .await
                .unwrap();
        if notified.is_some() {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "never confirmed");
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn a_queued_decision_read_before_or_after_recording_stays_read() {
    use tuttofare_server::approvals::{claim_notice, confirm_read, record_delivery};
    use tuttofare_server::time::now_millis;
    let app = test_app().await;
    let id = app.create_agent().await;
    let state = |approval: String| {
        let db = app.db.clone();
        async move {
            sqlx::query_as::<_, (Option<i64>, Option<i64>, Option<i64>)>(
                "SELECT notified_at, queued_at, notifying_at FROM approvals WHERE id = $1",
            )
            .bind(approval)
            .fetch_one(db.pool())
            .await
            .unwrap()
        }
    };
    for (n, read_first) in [(0, true), (1, false)] {
        let approval = pending_id(&tool(&app, &id, schedule(&format!("Job {n}"))).await);
        sqlx::query("UPDATE approvals SET status = 'rejected', notice = 'x' WHERE id = $1")
            .bind(&approval)
            .execute(app.db.pool())
            .await
            .unwrap();
        assert!(claim_notice(&app.db, &approval).await.unwrap());
        let message =
            [json!({"role": "user", "content": format!("[approval {approval} rejected]\nx")})];
        if read_first {
            // pi takes it from its queue before the delivery is recorded as queued.
            confirm_read(&app.db, &id, &message).await.unwrap();
            record_delivery(&app.db, &approval, None, Some(now_millis()))
                .await
                .unwrap();
        } else {
            // Recorded as queued, then read within the same millisecond.
            record_delivery(&app.db, &approval, None, Some(now_millis()))
                .await
                .unwrap();
            confirm_read(&app.db, &id, &message).await.unwrap();
        }
        let (notified, queued, claimed) = state(approval).await;
        assert!(notified.is_some(), "read_first: {read_first}");
        assert_eq!((queued, claimed), (None, None), "read_first: {read_first}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_requests_about_one_trigger_leave_one_pending() {
    let app = test_app().await;
    let id = app.create_agent().await;
    // A model calling the same tool several times at once.
    let calls: Vec<_> = (0..8)
        .map(|_| {
            let (agents, id) = (app.agents.clone(), id.clone());
            tokio::spawn(
                async move { tools::run(&agents, &id, &schedule("Digest").to_string()).await },
            )
        })
        .collect();
    for call in calls {
        let answer = call.await.unwrap();
        assert_eq!(answer["result"]["status"], "pending_approval", "{answer}");
    }
    assert_eq!(pending(&app).await.len(), 1);
}
