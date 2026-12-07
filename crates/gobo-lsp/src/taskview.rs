//! The task view: what the editor and the debugger show about coroutines.
//!
//! Two pieces of data cross the protocol (schema in `docs/guide/editor.md`):
//!
//! * **static**, from the compiler: `gobo/coroutines` returns, for a document, every `coro` with its
//!   `@reload` policy and its suspension sites (the resume points a task can wait at);
//! * **live**, from a running game: the client sends the notification `gobo/taskView` with the
//!   tasks the runtime reports (`bevy_gobo::TaskView`: behaviour, root coroutine, stack of
//!   `(function, line)`, what it waits for, paused or not). The server turns them into inlay hints
//!   ("waiting at line N") and code lenses ("12 tasks: 11 suspended, 1 paused").
//!
//! There may be no live runtime connection: without it the live part is empty and the static
//! part still works.
use crate::json::{Json, obj};

#[derive(Clone, Debug, PartialEq)]
pub struct TaskEntry {
    pub id: u64,
    pub behaviour: String,
    /// The coroutine the task started in (`run`, or the branch of a `race`).
    pub root: String,
    /// A display name for the entity (`shade_7`).
    pub entity: Option<String>,
    /// Innermost first: `(function, 1-based source line)` of the resume point.
    pub stack: Vec<(String, u32)>,
    /// `wait 0.8 s`, `wait_until`, `race: 2 branches`.
    pub waiting: String,
    pub paused: bool,
    /// The task is a branch of a `race` or `all`.
    pub branch: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskView {
    /// The script (uri) the tasks belong to; none: every open script.
    pub uri: Option<String>,
    pub tasks: Vec<TaskEntry>,
    /// Incremented by the sender; the server republishes hints when it changes.
    pub revision: u64,
}

impl TaskView {
    pub fn from_json(j: &Json) -> TaskView {
        let tasks = j
            .get("tasks")
            .and_then(Json::as_array)
            .unwrap_or(&[])
            .iter()
            .map(|t| TaskEntry {
                id: t.get("id").and_then(Json::as_i64).unwrap_or(0) as u64,
                behaviour: t
                    .get("behaviour")
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .into(),
                root: t.get("root").and_then(Json::as_str).unwrap_or("").into(),
                entity: t.get("entity").and_then(Json::as_str).map(str::to_string),
                stack: t
                    .get("stack")
                    .and_then(Json::as_array)
                    .unwrap_or(&[])
                    .iter()
                    .map(|f| {
                        (
                            f.get("function")
                                .and_then(Json::as_str)
                                .unwrap_or("")
                                .to_string(),
                            f.get("line").and_then(Json::as_u32).unwrap_or(0),
                        )
                    })
                    .collect(),
                waiting: t.get("waiting").and_then(Json::as_str).unwrap_or("").into(),
                paused: t.get("paused").and_then(Json::as_bool).unwrap_or(false),
                branch: t.get("branch").and_then(Json::as_bool).unwrap_or(false),
            })
            .collect();
        TaskView {
            uri: j.get("uri").and_then(Json::as_str).map(str::to_string),
            tasks,
            revision: j.get("revision").and_then(Json::as_i64).unwrap_or(0) as u64,
        }
    }

    pub fn to_json(&self) -> Json {
        obj([
            ("uri", self.uri.clone().into()),
            ("revision", (self.revision as i64).into()),
            (
                "tasks",
                Json::Arr(
                    self.tasks
                        .iter()
                        .map(|t| {
                            obj([
                                ("id", (t.id as i64).into()),
                                ("behaviour", t.behaviour.clone().into()),
                                ("root", t.root.clone().into()),
                                ("entity", t.entity.clone().into()),
                                (
                                    "stack",
                                    Json::Arr(
                                        t.stack
                                            .iter()
                                            .map(|(f, l)| {
                                                obj([
                                                    ("function", f.clone().into()),
                                                    ("line", (*l).into()),
                                                ])
                                            })
                                            .collect(),
                                    ),
                                ),
                                ("waiting", t.waiting.clone().into()),
                                ("paused", t.paused.into()),
                                ("branch", t.branch.into()),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    }

    /// Tasks whose innermost frame is on the 1-based `line`.
    pub fn at_line(&self, line: u32) -> Vec<&TaskEntry> {
        self.tasks
            .iter()
            .filter(|t| t.stack.first().is_some_and(|(_, l)| *l == line))
            .collect()
    }

    /// Tasks that started in coroutine `root` of `behaviour`.
    pub fn of_coro<'a>(&'a self, behaviour: &str, root: &str) -> Vec<&'a TaskEntry> {
        self.tasks
            .iter()
            .filter(|t| t.behaviour == behaviour && t.root == root && !t.branch)
            .collect()
    }
}

/// `12 tasks: 11 suspended, 1 paused` (the code lens above a coroutine).
pub fn summary(tasks: &[&TaskEntry]) -> String {
    let paused = tasks.iter().filter(|t| t.paused).count();
    let n = tasks.len();
    let mut s = format!("{n} task{}", if n == 1 { "" } else { "s" });
    if n > 0 {
        s.push_str(&format!(": {} suspended", n - paused));
        if paused > 0 {
            s.push_str(&format!(", {paused} paused"));
        }
    }
    s
}
