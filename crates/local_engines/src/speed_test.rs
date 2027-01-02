//! Gives every engine the same chats, and measures how fast the answers come.

use std::{
    path::{Path, PathBuf},
    pin::pin,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use collections::BTreeMap;
use futures::{
    AsyncBufReadExt as _, AsyncReadExt as _, FutureExt as _, StreamExt as _,
    future::{BoxFuture, try_join_all},
    io::BufReader,
};
use http_client::{AsyncBody, HttpClient, Method, Request};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use util::ResultExt as _;

use crate::{Endpoint, RunningEngine, wait};

pub const RUNS: usize = 3;
const ANSWER_TOKENS: u64 = 512;
const LONG_CHAT_TOKENS: u64 = 32_000;
const SAMPLE_LINES: usize = 200;
const CHATS_AT_ONCE: usize = 4;
/// Fewer tokens than this say nothing about the speed.
const MIN_ANSWER_TOKENS: u64 = 32;
const CHAT_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Results that are closer than this count as the same.
const SAME: f64 = 1.03;
const MAX_KEPT: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Test {
    ShortChat,
    LongChat,
    FourChats,
}

impl Test {
    pub const ALL: [Self; 3] = [Self::ShortChat, Self::LongChat, Self::FourChats];

    pub fn name(self) -> &'static str {
        match self {
            Self::ShortChat => "One short chat",
            Self::LongChat => "One long chat",
            Self::FourChats => "Four chats at once",
        }
    }
}

/// The middle one of the runs of a test.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Speed {
    /// Tokens per second of the answer, of all chats together.
    pub writing: f64,
    /// Tokens per second of the question.
    pub reading: f64,
    /// Seconds until the first word.
    pub first_word: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    pub graphics: Option<u64>,
    pub system: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EngineResult {
    pub engine: String,
    pub version: Option<String>,
    pub model_file: String,
    pub load_seconds: f64,
    /// What the engine and the model added to the memory in use.
    pub memory: Memory,
    pub speeds: BTreeMap<Test, Speed>,
    /// Without tools the agent can't read or change files.
    pub has_tools: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpeedTest {
    pub model: String,
    /// Seconds since 1970.
    pub finished: i64,
    pub context: u64,
    pub graphics_card: Option<String>,
    pub results: Vec<EngineResult>,
}

/// An engine that takes part in the test.
pub struct Contender {
    pub engine: String,
    pub version: Option<String>,
    pub model_file: String,
    pub start: BoxFuture<'static, Result<RunningEngine>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Loading,
    Loaded { seconds: f64 },
    Running { test: Test, run: usize },
    Done { test: Test, speed: Speed },
    Failed(String),
}

pub type MeasureMemory = Arc<dyn Fn() -> BoxFuture<'static, Memory> + Send + Sync>;

/// Tests the engines one after the other. Dropping the future stops the engine.
pub async fn run(
    contenders: Vec<Contender>,
    tests: &[Test],
    context: u64,
    http_client: Arc<dyn HttpClient>,
    measure_memory: MeasureMemory,
    report: impl Fn(usize, Step),
) -> Vec<EngineResult> {
    let mut long_text = None;
    let mut results = Vec::new();
    for (index, contender) in contenders.into_iter().enumerate() {
        let mut result = EngineResult {
            engine: contender.engine,
            version: contender.version,
            model_file: contender.model_file,
            load_seconds: 0.,
            memory: Memory::default(),
            speeds: BTreeMap::default(),
            has_tools: false,
            error: None,
        };
        report(index, Step::Loading);
        let before = measure_memory().await;
        let started = Instant::now();
        let tested = async {
            let running = contender.start.await?;
            result.has_tools = running
                .props
                .pointer("/chat_template_caps/supports_tools")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            result.load_seconds = started.elapsed().as_secs_f64();
            report(
                index,
                Step::Loaded {
                    seconds: result.load_seconds,
                },
            );
            let tested = test_engine(
                &running.endpoint,
                tests,
                context,
                &http_client,
                &mut long_text,
                &mut result.speeds,
                |step| report(index, step),
            )
            .await;
            let after = measure_memory().await;
            result.memory = Memory {
                graphics: after
                    .graphics
                    .zip(before.graphics)
                    .map(|(after, before)| after.saturating_sub(before)),
                system: after.system.saturating_sub(before.system),
            };
            if let Some(process) = running.process {
                process.stop().await;
            }
            tested
        }
        .await;
        if let Err(error) = tested {
            let error = format!("{error:#}");
            report(index, Step::Failed(error.clone()));
            result.error = Some(error);
        }
        results.push(result);
    }
    results
}

async fn test_engine(
    endpoint: &Endpoint,
    tests: &[Test],
    context: u64,
    http_client: &Arc<dyn HttpClient>,
    long_text: &mut Option<String>,
    speeds: &mut BTreeMap<Test, Speed>,
    report: impl Fn(Step),
) -> Result<()> {
    // Does not count: the first chat after loading is always slower.
    let sample = long_code(SAMPLE_LINES, 0);
    let warm_up = chat(endpoint, &sample, 64, http_client).await?;
    if long_text.is_none() {
        // The same text for all engines, so only the first one decides how long it is.
        // Leaves room for the answer, and for engines that count a bit more tokens.
        let fitting = (context / 10 * 9).saturating_sub(ANSWER_TOKENS);
        let wanted = LONG_CHAT_TOKENS.min(fitting);
        let per_line = warm_up.question_tokens as f64 / SAMPLE_LINES as f64;
        ensure!(per_line > 0., "The engine doesn't count tokens");
        *long_text = Some(long_code((wanted as f64 / per_line) as usize, 1));
    }
    let long_text = long_text.as_deref().unwrap_or_default();

    for test in tests.iter().copied() {
        let mut runs = Vec::new();
        for run in 0..RUNS {
            report(Step::Running { test, run: run + 1 });
            // Every question starts in another way, or the engine remembers it.
            let questions = match test {
                Test::ShortChat => vec![format!("Test {run}. {}", short_question(0))],
                Test::LongChat => vec![format!(
                    "Test {run}. Read this code.\n\n{long_text}\n\n{}",
                    short_question(1)
                )],
                Test::FourChats => (0..CHATS_AT_ONCE)
                    .map(|chat| format!("Chat {chat}, test {run}. {}", short_question(chat)))
                    .collect(),
            };
            let chats = try_join_all(
                questions
                    .iter()
                    .map(|question| chat(endpoint, question, ANSWER_TOKENS, http_client)),
            )
            .await?;
            runs.push(speed_of(&chats)?);
        }
        let speed = middle(&runs).context("nothing was measured")?;
        speeds.insert(test, speed);
        report(Step::Done { test, speed });
    }
    Ok(())
}

/// Programming is what the local models are used for most, and an engine that guesses
/// words ahead is not as fast for every kind of text.
fn short_question(index: usize) -> &'static str {
    const QUESTIONS: [&str; CHATS_AT_ONCE] = [
        "Write a complete Rust module with a least recently used cache. Explain every function in detail and add many tests.",
        "Write a complete TypeScript class that reads and writes CSV files. Explain every function in detail and add many tests.",
        "Write a complete Python script that renames photos by date. Explain every function in detail and add many tests.",
        "Write a complete Go program that checks a list of web addresses. Explain every function in detail and add many tests.",
    ];
    QUESTIONS.get(index).copied().unwrap_or(QUESTIONS[0])
}

fn long_code(lines: usize, seed: usize) -> String {
    (0..lines)
        .map(|line| {
            let number = (line + seed * 7919).wrapping_mul(2_654_435_761) % 100_000;
            format!("fn step_{line}(value: u64) -> u64 {{ value.rotate_left(3) ^ {number} }}\n")
        })
        .collect()
}

struct Chat {
    started: Instant,
    first: Instant,
    last: Instant,
    question_tokens: u64,
    remembered_tokens: u64,
    answer_tokens: u64,
}

async fn chat(
    endpoint: &Endpoint,
    question: &str,
    max_tokens: u64,
    http_client: &Arc<dyn HttpClient>,
) -> Result<Chat> {
    let answer = stream_chat(endpoint, question, max_tokens, http_client).fuse();
    let mut answer = pin!(answer);
    futures::select_biased! {
        chat = answer => chat,
        _ = pin!(wait(CHAT_TIMEOUT).fuse()) => anyhow::bail!("An answer took too long"),
    }
}

async fn stream_chat(
    endpoint: &Endpoint,
    question: &str,
    max_tokens: u64,
    http_client: &Arc<dyn HttpClient>,
) -> Result<Chat> {
    let body = json!({
        "model": endpoint.model,
        "messages": [{ "role": "user", "content": question }],
        "max_tokens": max_tokens,
        "temperature": 0,
        "seed": 1,
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(format!("{}/v1/chat/completions", endpoint.api_url))
        .header("Content-Type", "application/json");
    if let Some(api_key) = &endpoint.api_key {
        request = request.header("Authorization", format!("Bearer {api_key}"));
    }
    let request = request.body(AsyncBody::from(body.to_string()))?;
    let started = Instant::now();
    let mut response = http_client.send(request).await?;
    if !response.status().is_success() {
        let mut text = String::new();
        response
            .body_mut()
            .take(4096)
            .read_to_string(&mut text)
            .await?;
        let status = response.status();
        anyhow::bail!(crate::error_message(&text).unwrap_or_else(|| status.to_string()));
    }
    let mut lines = BufReader::new(response.into_body()).lines();
    let mut first = None;
    let mut last = started;
    let mut usage = None;
    while let Some(line) = lines.next().await {
        let line = line?;
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data == "[DONE]" {
            break;
        }
        let event: Value = serde_json::from_str(data)?;
        if let Some(error) = event.get("error") {
            anyhow::bail!("The engine stopped: {error}");
        }
        if let Some(found) = event.get("usage").filter(|usage| usage.is_object()) {
            usage = Some(found.clone());
        }
        let has_text = ["content", "reasoning", "reasoning_content"]
            .iter()
            .any(|part| {
                event
                    .pointer(&format!("/choices/0/delta/{part}"))
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.is_empty())
            });
        if has_text {
            last = Instant::now();
            first.get_or_insert(last);
        }
    }
    let usage = usage.context("The engine doesn't count tokens")?;
    let count = |path: &str| usage.pointer(path).and_then(Value::as_u64).unwrap_or(0);
    Ok(Chat {
        started,
        first: first.context("The engine gave no answer")?,
        last,
        question_tokens: count("/prompt_tokens"),
        remembered_tokens: count("/prompt_tokens_details/cached_tokens"),
        answer_tokens: count("/completion_tokens"),
    })
}

fn speed_of(chats: &[Chat]) -> Result<Speed> {
    let started = chats.iter().map(|chat| chat.started).min();
    let first = chats.iter().map(|chat| chat.first).min();
    let last = chats.iter().map(|chat| chat.last).max();
    let (started, first, last) = started
        .zip(first)
        .zip(last)
        .map(|((started, first), last)| (started, first, last))
        .context("there was no chat")?;
    let answers = chats.iter().map(|chat| chat.answer_tokens).sum::<u64>();
    let writing_time = last.duration_since(first).as_secs_f64();
    ensure!(
        answers >= MIN_ANSWER_TOKENS && writing_time > 0.,
        "The answer was too short to measure"
    );
    let read = chats
        .iter()
        .map(|chat| chat.question_tokens.saturating_sub(chat.remembered_tokens))
        .sum::<u64>();
    let first_word = first.duration_since(started).as_secs_f64();
    Ok(Speed {
        // The first token came at the moment that the clock starts.
        writing: answers.saturating_sub(1) as f64 / writing_time,
        reading: read as f64 / first_word.max(0.001),
        first_word,
    })
}

fn middle(runs: &[Speed]) -> Option<Speed> {
    let middle_of = |value: fn(&Speed) -> f64| {
        let mut values = runs.iter().map(value).collect::<Vec<_>>();
        values.sort_by(f64::total_cmp);
        values.get(values.len() / 2).copied()
    };
    Some(Speed {
        writing: middle_of(|speed| speed.writing)?,
        reading: middle_of(|speed| speed.reading)?,
        first_word: middle_of(|speed| speed.first_word)?,
    })
}

/// The one that stands out, or nothing when the best two are about the same.
pub fn best(values: &[Option<f64>], less_is_better: bool) -> Option<usize> {
    let mut known = values
        .iter()
        .enumerate()
        .filter_map(|(index, value)| Some((index, (*value)?)))
        .filter(|(_, value)| *value > 0.)
        .collect::<Vec<_>>();
    known.sort_by(|(_, left), (_, right)| {
        if less_is_better {
            left.total_cmp(right)
        } else {
            right.total_cmp(left)
        }
    });
    let (index, first) = *known.first()?;
    let (_, second) = *known.get(1)?;
    (first.max(second) / first.min(second) > SAME).then_some(index)
}

impl SpeedTest {
    /// The fastest writer, which is what people notice in a chat. An engine that can't
    /// give this model tools only wins from others without them.
    pub fn winner(&self) -> Option<&EngineResult> {
        let needs_tools = self.results.iter().any(|result| result.has_tools);
        let score = |result: &EngineResult| {
            [Test::ShortChat, Test::LongChat, Test::FourChats]
                .iter()
                .find_map(|test| result.speeds.get(test))
                .map(|speed| speed.writing)
                .filter(|_| result.error.is_none() && result.has_tools >= needs_tools)
        };
        let scores = self.results.iter().map(score).collect::<Vec<_>>();
        self.results.get(best(&scores, false)?)
    }
}

fn history_file() -> PathBuf {
    paths::data_dir().join("engines").join("speed-tests.json")
}

/// Earlier tests, newest first.
pub async fn load_history() -> Result<Vec<SpeedTest>> {
    load_from(&history_file()).await
}

/// Keeps a test and returns all that are kept, newest first.
pub async fn save_to_history(test: SpeedTest) -> Result<Vec<SpeedTest>> {
    save_to(&history_file(), test).await
}

async fn load_from(file: &Path) -> Result<Vec<SpeedTest>> {
    match async_fs::read(file).await {
        Ok(text) => Ok(serde_json::from_slice(&text)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

async fn save_to(file: &Path, test: SpeedTest) -> Result<Vec<SpeedTest>> {
    let mut history = load_from(file).await.log_err().unwrap_or_default();
    history.insert(0, test);
    history.truncate(MAX_KEPT);
    if let Some(folder) = file.parent() {
        async_fs::create_dir_all(folder).await?;
    }
    async_fs::write(file, serde_json::to_vec_pretty(&history)?).await?;
    Ok(history)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::TryStreamExt as _;
    use http_client::{FakeHttpClient, Response};

    #[test]
    fn a_small_difference_has_no_winner() {
        assert_eq!(best(&[Some(88.), Some(87.)], false), None);
        assert_eq!(best(&[Some(88.), Some(150.), None], false), Some(1));
        assert_eq!(best(&[Some(14.9), Some(4.4)], true), Some(1));
        assert_eq!(best(&[Some(88.), None], false), None);
    }

    #[test]
    fn the_middle_run_counts() {
        let run = |writing| Speed {
            writing,
            reading: 1.,
            first_word: 1.,
        };
        let speed = middle(&[run(10.), run(90.), run(12.)]).unwrap();
        assert_eq!(speed.writing, 12.);
    }

    fn contender(name: &str, works: bool) -> Contender {
        Contender {
            engine: name.into(),
            version: None,
            model_file: "file".into(),
            start: async move {
                ensure!(works, "no memory left");
                Ok(RunningEngine {
                    endpoint: Endpoint {
                        api_url: "http://engine".into(),
                        api_key: None,
                        model: "model".into(),
                    },
                    props: Value::Null,
                    process: None,
                })
            }
            .boxed(),
        }
    }

    #[test]
    fn a_broken_engine_does_not_stop_the_test() {
        let http_client = FakeHttpClient::create(|request| async move {
            let mut text = String::new();
            request.into_body().read_to_string(&mut text).await?;
            let question_tokens = text.len() / 4;
            let word = json!({ "choices": [{ "delta": { "content": "word" } }] });
            let usage = json!({
                "choices": [],
                "usage": { "prompt_tokens": question_tokens, "completion_tokens": 400 }
            });
            let first = format!("data: {word}\n\n");
            let rest = format!("data: {word}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
            let body =
                futures::stream::iter([(0, first), (5, rest)]).then(|(wait, text)| async move {
                    super::wait(Duration::from_millis(wait)).await;
                    std::io::Result::Ok(text.into_bytes())
                });
            Ok(Response::new(AsyncBody::from_reader(
                Box::pin(body).into_async_read(),
            )))
        });
        let results = smol::block_on(run(
            vec![contender("broken", false), contender("good", true)],
            &Test::ALL,
            65_536,
            http_client,
            Arc::new(|| async { Memory::default() }.boxed()),
            |_, _| {},
        ));
        assert_eq!(results[0].error.as_deref(), Some("no memory left"));
        let good = &results[1];
        assert_eq!(good.error, None);
        assert_eq!(good.speeds.len(), 3);
        let speed = good.speeds[&Test::ShortChat];
        assert!(
            speed.writing > 1_000. && speed.writing < 100_000.,
            "{speed:?}"
        );

        let test = SpeedTest {
            model: "model".into(),
            finished: 0,
            context: 65_536,
            graphics_card: None,
            results,
        };
        assert!(test.winner().is_none());
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("engines").join("tests.json");
        smol::block_on(async {
            save_to(&file, test.clone()).await.unwrap();
            assert_eq!(load_from(&file).await.unwrap(), vec![test]);
        });
    }
}
