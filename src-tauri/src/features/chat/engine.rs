//! The tool loop (Dayflow's GeminiDirectProvider.runDashboardChatLoop): send the conversation,
//! run every tool the model asks for, send the results back, until the model answers without
//! tools. Each request is trimmed to stay under the 90k input-token ceiling first.

use super::tools::{self, ToolContext, RESULT_MAX_CHARS};
use crate::llm::chat_api::{estimate_request_tokens, ChatRequest, ChatTransport, Msg, Stop, ToolResult, ToolSpec};
use crate::llm::client::MAX_INPUT_TOKENS;
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Dayflow allows 20 tool rounds; each round re-sends the whole conversation, so Daytrace stops
/// at 8 to bound the cost of one question.
pub const MAX_TOOL_ROUNDS: usize = 8;
pub const MAX_OUTPUT_TOKENS: u32 = 8192;
/// Earlier messages of the conversation sent with a new question (oldest dropped first).
pub const MAX_HISTORY_MESSAGES: usize = 40;
/// Target for the estimated input of one request: 20% under the 90k hard ceiling that `ChatApi`
/// enforces. The estimate counts JSON at 3 characters per token and prose at 3.5; after each
/// round the loop scales it by what the provider reported (`calibrate`).
pub const INPUT_BUDGET: usize = MAX_INPUT_TOKENS * 4 / 5;
/// The largest correction applied to the estimate.
const MAX_SCALE: f64 = 3.0;

/// The factor to apply to later estimates: the largest ratio of reported to estimated input
/// tokens seen so far, never below 1 (the estimate is never trusted to shrink).
pub fn calibrate(scale: f64, estimated: usize, reported: Option<i64>) -> f64 {
    match reported {
        Some(r) if r > 0 && estimated > 0 => scale.max(r as f64 / estimated as f64).clamp(1.0, MAX_SCALE),
        _ => scale,
    }
}

pub const ELIDED: &str = "[This earlier tool result was removed to keep the request small. Call the tool again if you still need it.]";
pub const ROUNDS_EXCEEDED: &str = "The assistant exceeded the maximum tool-call rounds. Please try a narrower query.";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ToolRun {
    pub name: String,
    pub label: String,
    pub input: Value,
    pub summary: String,
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "stage")]
pub enum Progress {
    Thinking,
    ToolStarted { name: String, label: String },
    ToolFinished { name: String, summary: String, ok: bool },
}

#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub text: String,
    pub tool_runs: Vec<ToolRun>,
    pub seen_card_ids: HashSet<i64>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub requests: usize,
}

#[derive(Debug)]
pub struct Cancelled;
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Stopped.")
    }
}
impl std::error::Error for Cancelled {}

/// Cuts a tool result to the hard cap, saying so to the model.
pub fn cap_result(content: String) -> String {
    if content.len() <= RESULT_MAX_CHARS {
        return content;
    }
    let mut end = RESULT_MAX_CHARS;
    while !content.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[Result truncated at {RESULT_MAX_CHARS} characters. Use a narrower date range or a limit.]", &content[..end])
}

/// Trims `messages` until the request fits under the ceiling: older tool results first, then
/// the oldest history messages, then the current turn's tool results. `history_len` is the
/// number of leading messages that came from earlier questions; it is updated as they go.
/// Any such edit also removes the thinking blocks (`strip_thinking`).
pub fn fit_to_budget(system: &str, tools: &[ToolSpec], messages: &mut Vec<Msg>, history_len: &mut usize, limit: usize) -> Result<()> {
    let mut edited = false;
    loop {
        if edited {
            strip_thinking(messages);
        }
        let est = estimate_request_tokens(&ChatRequest { system, messages, tools, max_tokens: 0 });
        if est <= limit {
            return Ok(());
        }
        // 1. Tool results of this turn except the latest batch.
        let last_results = messages.iter().rposition(|m| matches!(m, Msg::ToolResults(_)));
        if elide_one(messages, last_results) {
            edited = true;
            continue;
        }
        // 2. Oldest history. Keep the history starting with a user message.
        if *history_len > 0 {
            edited = true;
            messages.remove(0);
            *history_len -= 1;
            while *history_len > 0 && !matches!(messages.first(), Some(Msg::User(_))) {
                messages.remove(0);
                *history_len -= 1;
            }
            continue;
        }
        // 3. The latest tool results too.
        if elide_one(messages, None) {
            edited = true;
            continue;
        }
        bail!(
            "This question and the data it needs are too large to send (about {est} tokens; the limit is {limit}). Try a shorter question or a narrower date range."
        );
    }
}

/// Removes the thinking blocks from the echoed Claude replies. A block is signed for the exact
/// conversation before it: once an earlier message changed, the Claude 5.5 models can refuse the
/// request with HTTP 400. Text and tool calls stay.
fn strip_thinking(messages: &mut [Msg]) {
    for m in messages {
        if let Msg::Assistant { raw: Some(Value::Array(blocks)), .. } = m {
            blocks.retain(|b| b["type"] != "thinking" && b["type"] != "redacted_thinking");
        }
    }
}

fn elide_one(messages: &mut [Msg], skip_index: Option<usize>) -> bool {
    for (i, m) in messages.iter_mut().enumerate() {
        if Some(i) == skip_index {
            continue;
        }
        if let Msg::ToolResults(rs) = m
            && let Some(r) = rs.iter_mut().find(|r| r.content != ELIDED)
        {
            r.content = ELIDED.to_string();
            return true;
        }
    }
    false
}

async fn wait_cancel(flag: &AtomicBool) {
    while !flag.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// Runs one question to an answer. `history` holds earlier user/assistant text messages.
pub async fn run<T: ChatTransport>(
    transport: &T,
    ctx: &ToolContext,
    system: &str,
    history: Vec<Msg>,
    question: &str,
    cancel: &AtomicBool,
    on_progress: &mut (dyn FnMut(Progress) + Send),
) -> Result<Outcome> {
    let specs = tools::specs();
    let mut history = history;
    if history.len() > MAX_HISTORY_MESSAGES {
        history.drain(..history.len() - MAX_HISTORY_MESSAGES);
    }
    while matches!(history.first(), Some(Msg::Assistant { .. })) {
        history.remove(0);
    }
    let mut history_len = history.len();
    let mut messages = history;
    messages.push(Msg::User(question.to_string()));

    let mut out = Outcome::default();
    let mut interim_text: Vec<String> = Vec::new();
    let mut round = 0;
    let mut scale = 1.0;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(Cancelled.into());
        }
        fit_to_budget(system, &specs, &mut messages, &mut history_len, (INPUT_BUDGET as f64 / scale) as usize)?;
        on_progress(Progress::Thinking);
        let req = ChatRequest { system, messages: &messages, tools: &specs, max_tokens: MAX_OUTPUT_TOKENS };
        let estimated = estimate_request_tokens(&req);
        let reply = tokio::select! {
            r = transport.send(&req) => r?,
            _ = wait_cancel(cancel) => return Err(Cancelled.into()),
        };
        scale = calibrate(scale, estimated, reply.prompt_tokens);
        out.requests += 1;
        out.input_tokens += reply.usage.0.unwrap_or(0);
        out.output_tokens += reply.usage.1.unwrap_or(0);

        // A refusal can stop a reply halfway; the text before it is not an answer.
        if reply.stop == Stop::Refusal {
            bail!("The model declined to answer this question.");
        }
        if reply.calls.is_empty() {
            let mut text = reply.text.trim().to_string();
            if text.is_empty() {
                // The model may have answered before a last tool call.
                text = interim_text.join("\n\n").trim().to_string();
            }
            if text.is_empty() {
                match reply.stop {
                    Stop::MaxTokens => bail!("The answer was cut off before any text was written. Try a narrower question."),
                    _ => bail!("The model returned an empty answer."),
                }
            }
            out.text = text;
            return Ok(out);
        }
        if round >= MAX_TOOL_ROUNDS {
            return Err(anyhow!(ROUNDS_EXCEEDED));
        }
        round += 1;
        if !reply.text.trim().is_empty() {
            interim_text.push(reply.text.trim().to_string());
        }

        // Every tool_use needs a result; identical calls in one reply share one execution
        // (Dayflow's dashboardFunctionCallFingerprint).
        let mut results = Vec::with_capacity(reply.calls.len());
        let mut done: Vec<(String, String, bool)> = Vec::new();
        for call in &reply.calls {
            let fingerprint = format!("{}|{}", call.name, call.input);
            if let Some((_, content, is_error)) = done.iter().find(|(f, _, _)| *f == fingerprint) {
                results.push(ToolResult { call_id: call.id.clone(), content: content.clone(), is_error: *is_error });
                continue;
            }
            let label = tools::label(&call.name, &call.input);
            on_progress(Progress::ToolStarted { name: call.name.clone(), label: label.clone() });
            let output = match &call.arg_error {
                Some(e) => tools::ToolOutput {
                    content: serde_json::json!({"summary": format!("Invalid arguments: {e}"), "error": {"code": "invalid_arguments", "message": e}}).to_string(),
                    summary: format!("Invalid arguments: {e}"),
                    ok: false,
                    card_ids: vec![],
                },
                None => tools::execute(ctx, &call.name, &call.input),
            };
            on_progress(Progress::ToolFinished { name: call.name.clone(), summary: output.summary.clone(), ok: output.ok });
            out.seen_card_ids.extend(output.card_ids.iter().copied());
            out.tool_runs.push(ToolRun { name: call.name.clone(), label, input: call.input.clone(), summary: output.summary.clone(), ok: output.ok });
            let content = cap_result(output.content);
            done.push((fingerprint, content.clone(), !output.ok));
            results.push(ToolResult { call_id: call.id.clone(), content, is_error: !output.ok });
        }
        messages.push(Msg::Assistant { text: reply.text.clone(), calls: reply.calls.clone(), raw: Some(reply.raw.clone()) });
        messages.push(Msg::ToolResults(results));
    }
}

/// `[label](card:123)` links in an answer.
fn card_link_re() -> regex::Regex {
    regex::Regex::new(r"\[([^\]\n]+)\]\(card:/{0,2}(\d+)\)").expect("valid regex")
}

/// Card ids cited in `text`, in order of first appearance.
#[cfg(test)]
pub fn cited_ids(text: &str) -> Vec<i64> {
    let mut seen = Vec::new();
    for c in card_link_re().captures_iter(text) {
        if let Ok(id) = c[2].parse::<i64>()
            && !seen.contains(&id)
        {
            seen.push(id);
        }
    }
    seen
}

/// Keeps card links whose id is allowed (seen in tool results or cited earlier) and exists;
/// other links become plain text, so a made-up id never turns into a button.
pub fn sanitize_citations(text: &str, allowed: &HashSet<i64>, exists: impl Fn(i64) -> bool) -> (String, Vec<i64>) {
    let mut kept = Vec::new();
    let cleaned = card_link_re()
        .replace_all(text, |c: &regex::Captures| {
            let id = c[2].parse::<i64>().unwrap_or(-1);
            if allowed.contains(&id) && exists(id) {
                if !kept.contains(&id) {
                    kept.push(id);
                }
                format!("[{}](card:{id})", &c[1])
            } else {
                c[1].to_string()
            }
        })
        .into_owned();
    (cleaned, kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::chat::tools::tests::ctx;
    use crate::llm::chat_api::{Reply, ToolCall};
    use serde_json::json;
    use std::sync::Mutex;

    /// Replays scripted replies and records every request it receives.
    struct Script {
        replies: Mutex<Vec<Reply>>,
        seen: Mutex<Vec<Vec<Msg>>>,
    }

    impl Script {
        fn new(replies: Vec<Reply>) -> Script {
            Script { replies: Mutex::new(replies.into_iter().rev().collect()), seen: Mutex::new(vec![]) }
        }
    }

    impl ChatTransport for Script {
        fn send(&self, req: &ChatRequest<'_>) -> impl std::future::Future<Output = Result<Reply>> + Send {
            self.seen.lock().unwrap().push(req.messages.to_vec());
            let next = self.replies.lock().unwrap().pop();
            async move { next.ok_or_else(|| anyhow!("script exhausted")) }
        }
    }

    fn text(t: &str) -> Reply {
        Reply { text: t.into(), calls: vec![], stop: Stop::EndTurn, raw: json!([{"type": "text", "text": t}]), usage: (Some(100), Some(10)), prompt_tokens: None }
    }

    fn call(id: &str, name: &str, input: Value) -> Reply {
        Reply {
            text: String::new(),
            calls: vec![ToolCall { id: id.into(), name: name.into(), input, arg_error: None }],
            stop: Stop::ToolUse,
            raw: json!([]),
            usage: (Some(200), Some(20)),
            prompt_tokens: None,
        }
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
    }

    #[test]
    fn runs_tools_then_answers() {
        let c = ctx();
        let script = Script::new(vec![call("t1", "fetchTimeline", json!({"date": "2026-10-16"})), text("You wrote code.")]);
        let mut events = Vec::new();
        let flag = AtomicBool::new(false);
        let out = rt()
            .block_on(run(&script, &c, "sys", vec![Msg::User("old q".into()), Msg::Assistant { text: "old a".into(), calls: vec![], raw: None }], "What did I do?", &flag, &mut |p| events.push(p)))
            .unwrap();
        assert_eq!(out.text, "You wrote code.");
        assert_eq!(out.requests, 2);
        assert_eq!((out.input_tokens, out.output_tokens), (300, 30));
        assert_eq!(out.tool_runs.len(), 1);
        assert!(out.tool_runs[0].ok);
        assert_eq!(out.seen_card_ids.len(), 4);
        let seen = script.seen.lock().unwrap();
        assert_eq!(seen[0].len(), 3, "history plus the question");
        let Msg::ToolResults(rs) = &seen[1][4] else { panic!("tool results last") };
        assert_eq!(rs[0].call_id, "t1");
        assert!(rs[0].content.contains("Writing the chat feature"));
        assert!(matches!(events[1], Progress::ToolStarted { .. }));
    }

    #[test]
    fn stops_after_max_rounds() {
        let c = ctx();
        let replies = (0..=MAX_TOOL_ROUNDS).map(|i| call(&format!("t{i}"), "daySummary", json!({"date": "2026-10-16"}))).collect();
        let script = Script::new(replies);
        let flag = AtomicBool::new(false);
        let err = rt().block_on(run(&script, &c, "sys", vec![], "q", &flag, &mut |_| {})).unwrap_err();
        assert_eq!(err.to_string(), ROUNDS_EXCEEDED);
        assert_eq!(script.seen.lock().unwrap().len(), MAX_TOOL_ROUNDS + 1);
    }

    #[test]
    fn empty_and_cut_off_answers() {
        let c = ctx();
        let flag = AtomicBool::new(false);
        let cut = Reply { text: String::new(), calls: vec![], stop: Stop::MaxTokens, raw: json!([]), usage: (None, None), prompt_tokens: None };
        let err = rt().block_on(run(&Script::new(vec![cut]), &c, "s", vec![], "q", &flag, &mut |_| {})).unwrap_err();
        assert!(err.to_string().contains("cut off"));
        // Text written before a final tool call is used when the last reply is empty.
        let mut first = call("t1", "daySummary", json!({"date": "2026-10-16"}));
        first.text = "Here is your day.".into();
        let empty = Reply { text: String::new(), calls: vec![], stop: Stop::EndTurn, raw: json!([]), usage: (None, None), prompt_tokens: None };
        let out = rt().block_on(run(&Script::new(vec![first, empty]), &c, "s", vec![], "q", &flag, &mut |_| {})).unwrap();
        assert_eq!(out.text, "Here is your day.");
    }

    /// Catches a reply that a refusal cut off halfway and that is shown as the answer.
    #[test]
    fn a_refusal_after_some_text_is_an_error() {
        let c = ctx();
        let flag = AtomicBool::new(false);
        let mut cut = text("You started the day with");
        cut.stop = Stop::Refusal;
        let err = rt().block_on(run(&Script::new(vec![cut]), &c, "s", vec![], "q", &flag, &mut |_| {})).unwrap_err();
        assert!(err.to_string().contains("declined"), "{err}");
    }

    #[test]
    fn duplicate_calls_share_one_execution_and_errors_are_flagged() {
        let c = ctx();
        let mut r = call("a", "daySummary", json!({"date": "2026-10-16"}));
        r.calls.push(ToolCall { id: "b".into(), name: "daySummary".into(), input: json!({"date": "2026-10-16"}), arg_error: None });
        r.calls.push(ToolCall { id: "c".into(), name: "fetchTimeline".into(), input: json!({}), arg_error: None });
        let script = Script::new(vec![r, text("ok")]);
        let flag = AtomicBool::new(false);
        let out = rt().block_on(run(&script, &c, "s", vec![], "q", &flag, &mut |_| {})).unwrap();
        assert_eq!(out.tool_runs.len(), 2, "duplicate ran once");
        assert!(!out.tool_runs[1].ok);
        let seen = script.seen.lock().unwrap();
        let Msg::ToolResults(rs) = seen[1].last().unwrap() else { panic!() };
        assert_eq!(rs.len(), 3, "one result per call id");
        assert_eq!(rs[0].content, rs[1].content);
        assert!(rs[2].is_error);
    }

    #[test]
    fn cancel_stops_before_sending() {
        let c = ctx();
        let flag = AtomicBool::new(true);
        let script = Script::new(vec![text("never")]);
        let err = rt().block_on(run(&script, &c, "s", vec![], "q", &flag, &mut |_| {})).unwrap_err();
        assert!(err.downcast_ref::<Cancelled>().is_some());
        assert!(script.seen.lock().unwrap().is_empty());
    }

    #[test]
    fn fit_elides_old_results_then_history() {
        let big = "x".repeat(20_000);
        let mut messages = vec![
            Msg::User("old question".into()),
            Msg::Assistant { text: "y".repeat(20_000), calls: vec![], raw: None },
            Msg::User("new question".into()),
            Msg::Assistant { text: String::new(), calls: vec![], raw: None },
            Msg::ToolResults(vec![ToolResult { call_id: "1".into(), content: big.clone(), is_error: false }]),
            Msg::Assistant { text: String::new(), calls: vec![], raw: None },
            Msg::ToolResults(vec![ToolResult { call_id: "2".into(), content: big.clone(), is_error: false }]),
        ];
        let mut history_len = 2;
        // Limit that fits after dropping one tool result.
        let total = estimate_request_tokens(&ChatRequest { system: "s", messages: &messages, tools: &[], max_tokens: 0 });
        fit_to_budget("s", &[], &mut messages, &mut history_len, total - 3000).unwrap();
        let Msg::ToolResults(first) = &messages[4] else { panic!() };
        assert_eq!(first[0].content, ELIDED, "older result goes first");
        assert_eq!(history_len, 2, "history kept while results can shrink");
        // Tighter: history goes next, the latest result last.
        fit_to_budget("s", &[], &mut messages, &mut history_len, total - 9000).unwrap();
        assert_eq!(history_len, 0);
        assert!(matches!(&messages[0], Msg::User(q) if q == "new question"));
        let Msg::ToolResults(last) = messages.last().unwrap() else { panic!() };
        assert_eq!(last[0].content, big);
        // Impossible: the question alone is over the limit.
        let mut huge = vec![Msg::User("z".repeat(400_000))];
        let mut h = 0;
        let err = fit_to_budget("s", &[], &mut huge, &mut h, MAX_INPUT_TOKENS).unwrap_err();
        assert!(err.to_string().contains("too large"));
    }

    /// Catches a signed thinking block that is sent back after an earlier message was changed
    /// (HTTP 400 on the Claude 5.5 models), and one that is lost when nothing was changed.
    #[test]
    fn an_edit_removes_thinking_blocks() {
        let assistant = |id: &str| Msg::Assistant {
            text: String::new(),
            calls: vec![],
            raw: Some(json!([
                {"type": "thinking", "thinking": "", "signature": "sig"},
                {"type": "redacted_thinking", "data": "x"},
                {"type": "text", "text": "Looking."},
                {"type": "tool_use", "id": id, "name": "daySummary", "input": {}}
            ])),
        };
        let results = |id: &str, n: usize| Msg::ToolResults(vec![ToolResult { call_id: id.into(), content: "x".repeat(n), is_error: false }]);
        let types = |messages: &[Msg]| -> Vec<Vec<String>> {
            messages
                .iter()
                .filter_map(|m| match m {
                    Msg::Assistant { raw: Some(r), .. } => Some(r.as_array().unwrap().iter().map(|b| b["type"].as_str().unwrap().to_string()).collect()),
                    _ => None,
                })
                .collect()
        };
        let size = |m: &[Msg]| estimate_request_tokens(&ChatRequest { system: "s", messages: m, tools: &[], max_tokens: 0 });
        let stripped = vec![vec!["text".to_string(), "tool_use".to_string()]; 2];

        // An older tool result is replaced.
        let start = vec![Msg::User("q".into()), assistant("1"), results("1", 20_000), assistant("2"), results("2", 20_000)];
        let mut m = start.clone();
        fit_to_budget("s", &[], &mut m, &mut 0, size(&start)).unwrap();
        assert_eq!(m, start, "a request that fits is sent back unchanged");
        fit_to_budget("s", &[], &mut m, &mut 0, size(&start) - 3000).unwrap();
        assert_eq!(types(&m), stripped, "after an elision");

        // Only history is dropped: the one tool result is the latest and stays.
        let mut m = vec![Msg::User("old".into()), Msg::Assistant { text: "y".repeat(20_000), calls: vec![], raw: None }, Msg::User("q".into()), assistant("1"), results("1", 100)];
        let limit = size(&m) - 3000;
        let mut history_len = 2;
        fit_to_budget("s", &[], &mut m, &mut history_len, limit).unwrap();
        assert_eq!((history_len, m.len()), (0, 3));
        assert_eq!(types(&m), stripped[..1], "after a history drop");

        // The latest result goes last.
        let mut m = vec![Msg::User("q".into()), assistant("1"), results("1", 20_000)];
        let limit = size(&m) - 3000;
        fit_to_budget("s", &[], &mut m, &mut 0, limit).unwrap();
        assert_eq!(types(&m), stripped[..1], "after the latest result was replaced");
    }

    #[test]
    fn calibration_only_grows_the_estimate() {
        assert_eq!(calibrate(1.0, 1000, Some(1300)), 1.3);
        assert_eq!(calibrate(1.3, 1000, Some(800)), 1.3, "a smaller report does not shrink it");
        assert_eq!(calibrate(1.0, 1000, Some(500)), 1.0);
        assert_eq!(calibrate(1.0, 1000, None), 1.0);
        assert_eq!(calibrate(1.0, 100, Some(10_000)), MAX_SCALE);
    }

    #[test]
    fn reported_usage_shrinks_the_next_request() {
        // The first reply reports twice the estimated input; the second request must then fit
        // under half the budget, so the big tool result of round one is elided before round two.
        let c = ctx();
        let flag = AtomicBool::new(false);
        // History big enough to fit the budget unscaled but not at twice the size.
        let history = vec![Msg::User("old".into()), Msg::Assistant { text: "y".repeat(INPUT_BUDGET * 7 / 2 * 2 / 3), calls: vec![], raw: None }];
        let mut first_request = history.clone();
        first_request.push(Msg::User("q".into()));
        let estimated = estimate_request_tokens(&ChatRequest { system: "s", messages: &first_request, tools: &tools::specs(), max_tokens: 0 });
        assert!(estimated < INPUT_BUDGET && estimated * 2 > INPUT_BUDGET);
        let mut first = call("t1", "fetchTimeline", json!({"date": "2026-10-16"}));
        first.prompt_tokens = Some(estimated as i64 * 2);
        let mut second = call("t2", "fetchObservations", json!({"date": "2026-10-16"}));
        second.prompt_tokens = Some(1);
        let script = Script::new(vec![first, second, text("done")]);
        let out = rt().block_on(run(&script, &c, "s", history, "q", &flag, &mut |_| {})).unwrap();
        assert_eq!(out.text, "done");
        let seen = script.seen.lock().unwrap();
        assert_eq!(seen[0].len(), 3, "first request keeps the history");
        assert!(matches!(&seen[1][0], Msg::User(q) if q == "q"), "history dropped once usage showed the estimate was low");
    }

    #[test]
    fn caps_tool_results() {
        let s = cap_result("é".repeat(RESULT_MAX_CHARS));
        assert!(s.len() < RESULT_MAX_CHARS + 200);
        assert!(s.ends_with("or a limit.]"));
        assert_eq!(cap_result("short".into()), "short");
    }

    #[test]
    fn citations_are_checked() {
        let text = "You reviewed [the PR](card:12) and then [scrolled](card:99), see [again](card://12).";
        assert_eq!(cited_ids(text), vec![12, 99]);
        let allowed: HashSet<i64> = [12, 99].into_iter().collect();
        let (clean, kept) = sanitize_citations(text, &allowed, |id| id == 12);
        assert_eq!(clean, "You reviewed [the PR](card:12) and then scrolled, see [again](card:12).");
        assert_eq!(kept, vec![12]);
        let (clean, kept) = sanitize_citations("[x](card:12)", &HashSet::new(), |_| true);
        assert_eq!((clean.as_str(), kept.len()), ("x", 0));
    }
}
