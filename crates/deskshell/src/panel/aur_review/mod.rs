//! The review of AUR updates: what changed in each package, and the approval.

mod diff;
mod document;
mod fresh;
mod gate;
mod texts;
mod view;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::{SystemTime, UNIX_EPOCH};

use deskshell_pacman::review::{self, Digest, Loaded, Problem, Stand};
use deskshell_system::install::build::log_name;
use iced::Task;
use iced::widget::{Id, operation, scrollable};
use tracing::debug;

use self::diff::Place;
pub use self::diff::ROW;
use self::document::Document;
pub use self::gate::READING;
pub(super) use self::texts::grouped;
use self::texts::{ListRow, Texts};
use super::{Effect, Env, clipboard, open_url};
use crate::aur::desk::{Desk, Entry};
use crate::aur::step::{self, Step};
use crate::aur::{Inputs, Request};
use crate::updates;

/// What fits at the full width of the card. The diff cuts itself again where it has less.
const COLUMNS: usize = 114;

static NOTHING: LazyLock<Desk> = LazyLock::new(Desk::default);

fn inputs_of<'a>(env: &Env<'a>) -> Inputs<'a> {
    match env.aur {
        Some(inputs) => inputs,
        None => Inputs { desk: &NOTHING, official: 0, config: None },
    }
}

/// The fetched files of one package with their diff, cut on the worker thread.
#[derive(Clone)]
pub struct Fetched {
    loaded: Arc<Loaded>,
    document: Document,
    texts: Texts,
    seen: Vec<bool>,
}

impl std::fmt::Debug for Fetched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fetched")
            .field("base", &self.loaded.waiting.base)
            .field("document", &self.document)
            .finish()
    }
}

impl Fetched {
    pub fn new(loaded: Loaded, columns: usize) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() as i64);
        Self {
            document: Document::new(&loaded.changes, columns),
            texts: Texts::new(&loaded, now),
            seen: vec![false; loaded.changes.len()],
            loaded: Arc::new(loaded),
        }
    }

    fn binary(&self) -> Option<&str> {
        self.loaded
            .changes
            .iter()
            .zip(&self.texts.files)
            .find(|(change, _)| change.binary)
            .map(|(_, file)| file.name.as_str())
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    /// Something this panel shows changed.
    Refresh,
    Move(i32),
    Select(usize),
    Page(i32),
    /// Only draws the panel, because iced applies a scroll operation without drawing it.
    Scrolled,
    Columns(usize),
    Jump(usize),
    Unfold {
        showing: u64,
        file: u32,
        row: u32,
    },
    /// A frame has drawn this much of the diff.
    Drawn {
        showing: u64,
        place: Place,
    },
    /// What `token` stands for was on the screen for [`READING`].
    Due(u64),
    /// Approve or take back, whichever `token` stands for.
    Act(u64),
    Skip(u64),
    Fetched {
        opening: u64,
        base: String,
        result: Result<Box<Fetched>, Problem>,
    },
    Retry,
    BuildAgain,
    OpenLog,
    OpenPage,
    CopyKey(usize),
    Run(Step),
    /// The shell wrote what `token` asked for, or could not.
    Stored {
        token: u64,
        result: Result<(), String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Approve,
    TakeBack,
}

#[derive(Debug)]
struct DiffId(Id);

impl Default for DiffId {
    fn default() -> Self {
        Self(Id::unique())
    }
}

/// What a press on the main button of a package would decide.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Decision {
    base: String,
    digest: Digest,
    action: Action,
}

/// A write that the shell has not answered yet. Nothing else may be decided until then.
#[derive(Debug)]
struct Storing {
    token: u64,
    base: String,
    approves: bool,
}

#[derive(Debug, Default)]
pub struct AurReview {
    opening: u64,
    selected: Option<String>,
    skipped: Vec<String>,
    packages: HashMap<String, Result<Fetched, Problem>>,
    /// The files of the last openings. The AUR takes seconds to pack an archive.
    kept: HashMap<String, Arc<Loaded>>,
    fetching: Option<String>,
    /// Counts what the diff showed. Its place, its rows and the seen ends start new with it.
    showing: u64,
    /// Of this showing alone, so a scroll that was asked for before a change moves nothing after it.
    diff: DiffId,
    /// Counts the decisions, so a press on an old one is known.
    token: u64,
    decision: Option<Decision>,
    due: bool,
    storing: Option<Storing>,
    error: Option<String>,
    columns: Option<usize>,
    /// What the last frame showed of the diff.
    drawn: Option<Place>,
    list: Vec<ListRow>,
    button: String,
}

impl AurReview {
    pub fn open(&mut self, env: &Env<'_>) -> Task<Message> {
        self.release();
        let entries = &inputs_of(env).desk.entries;
        self.kept.retain(|base, _| {
            entries
                .iter()
                .any(|entry| entry.waiting.base == *base)
        });
        self.sync(env);
        self.fetch(env)
    }

    /// Only the fetched files go on into the next opening, and no skip or seen end.
    pub fn release(&mut self) {
        let Self { opening, showing, token, columns, .. } = *self;
        *self = Self {
            opening: opening + 1,
            showing: showing + 1,
            token: token + 1,
            columns,
            kept: std::mem::take(&mut self.kept),
            ..Self::default()
        };
    }

    pub fn update(
        &mut self,
        message: Message,
        env: &Env<'_>,
        effects: &mut Vec<Effect>,
    ) -> Task<Message> {
        let desk = inputs_of(env).desk;
        match message {
            Message::Scrolled => return Task::none(),
            Message::Drawn { showing, place } => {
                if showing == self.showing {
                    self.saw(place);
                }
                return Task::none();
            }
            Message::Page(pages) => return self.page(pages),
            Message::Jump(file) => return self.jump(file),
            Message::Refresh => {}
            Message::Move(offset) => self.move_selection(desk, offset),
            Message::Select(index) => {
                if let Some(entry) = desk.entries.get(index) {
                    self.select(&entry.waiting.base);
                }
            }
            Message::Columns(columns) => {
                self.columns = Some(columns);
                for fetched in self.packages.values_mut().flatten() {
                    fetched
                        .document
                        .set_columns(&fetched.loaded.changes, columns);
                }
            }
            Message::Unfold { showing, file, row } => {
                if showing == self.showing
                    && let Some(fetched) = self.shown_mut()
                {
                    fetched
                        .document
                        .open(&fetched.loaded.changes, file, row);
                }
            }
            Message::Due(token) => self.due |= token == self.token,
            Message::Act(token) => {
                if let Some(request) = self.act(token) {
                    effects.push(Effect::Aur(request));
                }
            }
            Message::Skip(showing) => {
                if showing == self.showing
                    && let Some(base) = &self.selected
                {
                    if !self.skipped.contains(base) {
                        self.skipped.push(base.clone());
                    }
                    self.advance(desk);
                }
            }
            Message::Fetched { opening, base, result } => {
                if let Ok(fetched) = &result {
                    self.kept
                        .insert(base.clone(), Arc::clone(&fetched.loaded));
                }
                if opening != self.opening {
                    return Task::none();
                }
                match &result {
                    Ok(fetched) => {
                        let waiting = &fetched.loaded.waiting;
                        if !desk
                            .entries
                            .iter()
                            .any(|entry| entry.waiting == *waiting)
                        {
                            effects.push(Effect::Aur(Request::Heard(Some(Box::new(
                                waiting.clone(),
                            )))));
                        }
                    }
                    Err(problem) => {
                        debug!(base, ?problem, "no files to review");
                        if *problem == Problem::Done {
                            effects.push(Effect::Aur(Request::Heard(None)));
                        }
                    }
                }
                self.fetching = None;
                if self.selected.as_ref() == Some(&base) {
                    self.shows_anew();
                }
                let result = result.map(|mut fetched| {
                    if let Some(columns) = self.columns {
                        fetched
                            .document
                            .set_columns(&fetched.loaded.changes, columns);
                    }
                    *fetched
                });
                self.packages.insert(base, result);
            }
            Message::Retry => {
                if let Some(base) = &self.selected
                    && let Some(Err(_)) = self.packages.get(base)
                {
                    self.packages.remove(base);
                }
            }
            Message::BuildAgain => {
                if self.storing.is_none()
                    && let Some(base) = &self.selected
                {
                    let (token, base) = (self.token, base.clone());
                    self.storing = Some(Storing { token, base: base.clone(), approves: false });
                    effects.push(Effect::Aur(Request::BuildAgain { token, base }));
                }
            }
            Message::OpenLog => {
                if let Some(base) = &self.selected {
                    let log = updates::log_dir().join(log_name(base));
                    effects.push(Effect::Close);
                    effects.push(Effect::Spawn { argv: updates::log_argv(&log), cwd: None });
                }
            }
            Message::OpenPage => {
                if let Some(base) = &self.selected {
                    effects.push(Effect::Close);
                    effects.push(Effect::Spawn { argv: open_url(texts::page(base)), cwd: None });
                }
            }
            Message::CopyKey(index) => {
                if let Some(command) = self
                    .shown()
                    .and_then(|fetched| fetched.loaded.needs.keys.get(index))
                    .and_then(|key| texts::key_command(key))
                {
                    effects.push(Effect::Clipboard(clipboard::Request::CopyText(
                        command,
                    )));
                }
            }
            Message::Run(step) => effects.push(Effect::Aur(Request::Run(step))),
            Message::Stored { token, result } => {
                let Some(stored) = self
                    .storing
                    .take_if(|storing| storing.token == token)
                else {
                    return Task::none();
                };
                if stored.approves && result.is_ok() {
                    self.skipped
                        .retain(|base| *base != stored.base);
                }
                if self.selected.as_ref() == Some(&stored.base) {
                    match result {
                        Ok(()) if stored.approves => self.advance(desk),
                        Ok(()) => {}
                        Err(error) => self.error = Some(error),
                    }
                }
            }
        }
        self.sync(env);
        self.fetch(env)
    }

    fn shown(&self) -> Option<&Fetched> {
        self.packages
            .get(self.selected.as_ref()?)?
            .as_ref()
            .ok()
    }

    fn shown_mut(&mut self) -> Option<&mut Fetched> {
        self.packages
            .get_mut(self.selected.as_ref()?)?
            .as_mut()
            .ok()
    }

    fn select(&mut self, base: &str) {
        if self.selected.as_deref() != Some(base) {
            self.selected = Some(base.to_owned());
            self.shows_anew();
        }
    }

    fn shows_anew(&mut self) {
        self.showing += 1;
        self.diff = DiffId::default();
        self.drawn = None;
        self.error = None;
        if let Some(fetched) = self.shown_mut() {
            fetched.seen.fill(false);
        }
    }

    fn position(&self, desk: &Desk) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        desk.entries
            .iter()
            .position(|entry| entry.waiting.base == *selected)
    }

    fn move_selection(&mut self, desk: &Desk, offset: i32) {
        let count = desk.entries.len() as i64;
        if count == 0 {
            return;
        }
        let at = self.position(desk).unwrap_or(0) as i64;
        let next = (at + i64::from(offset)).rem_euclid(count) as usize;
        self.select(&desk.entries[next].waiting.base);
    }

    /// To the next package that waits for a decision, or nowhere.
    fn advance(&mut self, desk: &Desk) {
        let at = self.position(desk).unwrap_or(0);
        let next = desk
            .entries
            .iter()
            .cycle()
            .skip(at + 1)
            .take(desk.entries.len().saturating_sub(1))
            .find(|entry| {
                entry.stand() == Stand::ToReview
                    && !self
                        .skipped
                        .contains(&entry.waiting.base)
            });
        if let Some(entry) = next {
            self.select(&entry.waiting.base);
        }
    }

    fn saw(&mut self, place: Place) {
        let Some(fetched) = self.shown_mut() else {
            return;
        };
        if fetched.document.version() != place.version {
            return;
        }
        let ends = fetched.document.ends();
        for (seen, end) in fetched.seen.iter_mut().zip(ends) {
            *seen |= place.shows(end);
        }
        self.drawn = Some(place);
    }

    /// Counts from the last drawn frame, so no press goes over a page that was not drawn.
    fn page(&self, pages: i32) -> Task<Message> {
        let (Some(fetched), Some(place)) = (self.shown(), self.drawn) else {
            return Task::none();
        };
        if fetched.document.version() != place.version {
            return Task::none();
        }
        let step = ((place.height / ROW).floor() - 1.0).max(1.0) * ROW;
        let height = fetched.document.lines().len() as f32 * ROW;
        let most = (height - place.height).max(0.0);
        let target = ((place.top / ROW).round() * ROW + pages as f32 * step).clamp(0.0, most);
        self.scroll_to(target)
    }

    fn jump(&self, file: usize) -> Task<Message> {
        let Some(line) = self
            .shown()
            .and_then(|fetched| fetched.document.start_of(file))
        else {
            return Task::none();
        };
        self.scroll_to(line as f32 * ROW)
    }

    fn scroll_to(&self, target: f32) -> Task<Message> {
        operation::scroll_to(
            self.diff.0.clone(),
            scrollable::AbsoluteOffset { x: None, y: Some(target) },
        )
        .chain(Task::done(Message::Scrolled))
    }

    /// The rules of the approval. The digest of the request is the one of the drawn files, because
    /// `token` changes with it.
    fn act(&mut self, token: u64) -> Option<Request> {
        if token != self.token || !self.may_act() {
            return None;
        }
        let decision = self.decision.as_ref()?;
        let request = match decision.action {
            Action::Approve => {
                Request::Approve { token, loaded: Arc::clone(&self.shown()?.loaded) }
            }
            Action::TakeBack => Request::TakeBack { token, base: decision.base.clone() },
        };
        self.storing = Some(Storing {
            token,
            base: decision.base.clone(),
            approves: decision.action == Action::Approve,
        });
        self.error = None;
        Some(request)
    }

    fn may_act(&self) -> bool {
        self.due
            && self.storing.is_none()
            && match self
                .decision
                .as_ref()
                .map(|decision| decision.action)
            {
                Some(Action::Approve) => self.shown().is_some_and(|fetched| {
                    fetched.loaded.approvable() && fetched.seen.iter().all(|seen| *seen)
                }),
                Some(Action::TakeBack) => true,
                None => false,
            }
    }

    fn decide(&self, desk: &Desk) -> Option<Decision> {
        let entry = &desk.entries[self.position(desk)?];
        let base = &entry.waiting.base;
        let approved = entry
            .approval
            .as_ref()
            .map(|approval| approval.digest);
        let files = self
            .shown()
            .map(|fetched| fetched.loaded.digest);
        let (digest, action) = match (files, approved) {
            (Some(files), Some(approved)) if files == approved => (files, Action::TakeBack),
            (Some(files), _) => (files, Action::Approve),
            (None, Some(approved)) if entry.stand() != Stand::ToReview => {
                (approved, Action::TakeBack)
            }
            (None, _) => return None,
        };
        Some(Decision { base: base.clone(), digest, action })
    }

    /// Brings the selection, the decision and the texts in line with the desk.
    fn sync(&mut self, env: &Env<'_>) {
        let inputs = inputs_of(env);
        let desk = inputs.desk;
        if self.position(desk).is_none() {
            let first = desk
                .entries
                .iter()
                .find(|entry| entry.stand() == Stand::ToReview)
                .or(desk.entries.first());
            let base = first.map(|entry| entry.waiting.base.clone());
            if base != self.selected {
                self.selected = base;
                self.shows_anew();
            }
        }
        let decision = self.decide(desk);
        if decision != self.decision {
            self.decision = decision;
            self.token += 1;
            self.due = false;
        }
        self.list.clear();
        self.list
            .extend(desk.entries.iter().map(|entry| {
                ListRow::new(
                    entry,
                    self.packages.get(&entry.waiting.base),
                    self.skipped
                        .contains(&entry.waiting.base),
                )
            }));
        self.button = step::next(inputs).map_or_else(String::new, |next| step::label(next, inputs));
    }

    /// One download at a time, the selected package first.
    fn fetch(&mut self, env: &Env<'_>) -> Task<Message> {
        let inputs = inputs_of(env);
        let Some(config) = inputs.config else {
            return Task::none();
        };
        if self.fetching.is_some() {
            return Task::none();
        }
        let missing = |entry: &&Entry| {
            !self
                .packages
                .contains_key(&entry.waiting.base)
        };
        let entries = &inputs.desk.entries;
        let Some(entry) = self
            .position(inputs.desk)
            .map(|at| &entries[at])
            .filter(missing)
            .or_else(|| entries.iter().find(missing))
        else {
            return Task::none();
        };
        let waiting = entry.waiting.clone();
        let base = waiting.base.clone();
        self.fetching = Some(base.clone());
        let config = Arc::clone(config);
        let kept = self.kept.get(&base).cloned();
        let columns = self.columns.unwrap_or(COLUMNS);
        let opening = self.opening;
        let load = move || {
            review::load(
                &config,
                &waiting,
                kept.as_deref(),
                SystemTime::now(),
            )
            .map(|loaded| Box::new(Fetched::new(loaded, columns)))
        };
        Task::perform(
            deskshell_system::on_thread("aur-review", load),
            move |result| Message::Fetched {
                opening,
                base,
                result: result.unwrap_or_else(|| {
                    Err(Problem::Unreachable(String::from(
                        "the download stopped",
                    )))
                }),
            },
        )
    }
}
