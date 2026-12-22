//! The task that keeps one table: it hears the pages, watches the clock,
//! saves the game, shows everybody the change and tells the bot.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep, sleep_until};
use tracing::{error, info, warn};
use uno_link::{Stage, TableAnswer, TableReport};

use crate::bot::Bot;
use crate::chat::{Chat, Line};
use crate::files::Files;
use crate::table::{Action, History, Refused, Table, View};

/// Pages one person may have open; one more closes the oldest.
const PAGES_EACH: usize = 3;
/// Messages waiting for a page before it counts as gone.
const PAGE_QUEUE: usize = 32;
const ROOM_QUEUE: usize = 64;
/// How often the bot hears that the table is still there.
const REMIND: Duration = Duration::from_mins(5);
/// How long to wait before telling the bot again; doubles up to the longest.
const FIRST_RETRY: Duration = Duration::from_millis(500);
const LONGEST_RETRY: Duration = Duration::from_secs(30);

/// What a page asks for.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Asked {
    /// What has happened in the game so far.
    History,
    /// To tell everybody at the table something.
    Say { text: String },
    #[serde(untagged)]
    Act(Action),
}

/// What a page is told.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToPage {
    /// The bot does not answer yet.
    Wait,
    Welcome {
        key: String,
        you: u64,
    },
    Refused {
        reason: uno_link::Refusal,
    },
    Table(Box<View>),
    /// What has happened in the game, for the page that asked.
    History(History),
    /// What people say: all the lines that are kept, or a new one.
    Chat {
        all: bool,
        lines: Vec<Line>,
    },
    /// The move was not taken.
    Nope {
        reason: Refused,
    },
    /// The person has opened the game in too many other places.
    Replaced,
    /// The table is closed for good.
    Closed,
}

impl ToPage {
    /// # Panics
    /// Never: every message can be written as JSON.
    pub fn text(&self) -> String {
        serde_json::to_string(self).expect("a message can be written")
    }
}

/// How somebody comes in.
pub enum Pass {
    /// The bot knows who they are.
    Person { id: u64, name: String },
    /// The page was here before.
    Key(String),
}

/// A page that came in: its number in the room and what the room tells it.
pub struct Seen {
    pub page: u64,
    pub told: mpsc::Receiver<String>,
}

enum ToRoom {
    Enter {
        pass: Pass,
        answer: oneshot::Sender<Seen>,
    },
    Ask {
        page: u64,
        asked: Asked,
    },
    Left {
        page: u64,
    },
    /// The bot no longer wants the table.
    Unwanted,
}

struct Page {
    number: u64,
    person: u64,
    tell: mpsc::Sender<String>,
}

/// The way to the task that keeps a table.
#[derive(Clone)]
pub struct Room(mpsc::Sender<ToRoom>);

impl Room {
    /// The room of `table` and the work that keeps it, which ends when the table closes.
    pub fn new(
        table: Table,
        files: Arc<Files>,
        bot: Bot,
    ) -> (Self, impl Future<Output = ()> + Send) {
        let (sender, messages) = mpsc::channel(ROOM_QUEUE);
        let room = Self(sender);
        let (report, reports) = watch::channel(table.report());
        let keeper = Keeper {
            table,
            chat: Chat::default(),
            files,
            report,
            pages: Vec::new(),
            next_page: 0,
        };
        let work = {
            let room = room.clone();
            async move {
                // The bot still has to hear that the table closed.
                tokio::join!(keeper.keep(messages), tell_bot(bot, reports, room));
            }
        };
        (room, work)
    }

    /// Opens the page of somebody. `None` when the key is nobody's or the table is closed.
    pub async fn enter(&self, pass: Pass) -> Option<Seen> {
        let (answer, answered) = oneshot::channel();
        self.0.send(ToRoom::Enter { pass, answer }).await.ok()?;
        answered.await.ok()
    }

    pub async fn ask(&self, page: u64, asked: Asked) {
        // A closed table has told the page so already.
        let _ = self.0.send(ToRoom::Ask { page, asked }).await;
    }

    pub async fn left(&self, page: u64) {
        let _ = self.0.send(ToRoom::Left { page }).await;
    }
}

struct Keeper {
    table: Table,
    /// Not a part of the table, so that it is never saved with it.
    chat: Chat,
    files: Arc<Files>,
    report: watch::Sender<TableReport>,
    pages: Vec<Page>,
    next_page: u64,
}

impl Keeper {
    async fn keep(mut self, mut messages: mpsc::Receiver<ToRoom>) {
        let code = self.table.code().to_owned();
        while !self.table.is_closed() {
            let wake = self.table.wake_at();
            let changed = tokio::select! {
                Some(message) = messages.recv() => self.hear(message),
                () = async { sleep_until(wake.unwrap_or_else(Instant::now)).await }, if wake.is_some() => {
                    self.table.tick(Instant::now())
                }
            };
            if changed && !self.table.is_closed() {
                if let Err(error) = self.files.save(&self.table).await {
                    // The game goes on in memory.
                    error!(code, "cannot save the game: {error:#}");
                }
                self.show();
            }
            self.report.send_if_modified(|told| {
                let report = self.table.report();
                let news = *told != report;
                *told = report;
                news
            });
        }

        for page in &self.pages {
            let _ = page.tell.try_send(ToPage::Closed.text());
        }
        if let Err(error) = self.files.remove(&code).await {
            warn!(code, "cannot remove the file of a closed table: {error:#}");
        }
        info!(code, "table closed");
    }

    /// Returns whether the table changed.
    fn hear(&mut self, message: ToRoom) -> bool {
        let now = Instant::now();
        match message {
            ToRoom::Enter { pass, answer } => self.let_in(pass, answer, now),
            ToRoom::Ask { page, asked } => {
                let Some(from) = self.pages.iter().find(|one| one.number == page) else {
                    return false;
                };
                let done = match asked {
                    Asked::Act(action) => self.table.act(from.person, action, now).map(|()| true),
                    Asked::History => {
                        let history = ToPage::History(self.table.history()).text();
                        let told = from.tell.try_send(history).is_ok();
                        return !told && self.see_off(page, now);
                    }
                    Asked::Say { text } => {
                        let name = self.table.name(from.person);
                        let line = self.chat.say(from.person, name, &text, now);
                        line.map(|line| line.is_some_and(|line| self.pass_on(line, now)))
                    }
                };
                done.unwrap_or_else(|reason| {
                    self.tell(page, &ToPage::Nope { reason });
                    false
                })
            }
            ToRoom::Left { page } => self.see_off(page, now),
            ToRoom::Unwanted => {
                self.table.close();
                true
            }
        }
    }

    fn let_in(&mut self, pass: Pass, answer: oneshot::Sender<Seen>, now: Instant) -> bool {
        let (person, key) = match pass {
            Pass::Person { id, name } => (id, self.table.enter(id, name, now)),
            Pass::Key(key) => match self.table.who(&key) {
                Some(id) => (id, key),
                None => return false,
            },
        };
        self.table.connected(person);
        let theirs = self.pages.iter().filter(|page| page.person == person);
        if theirs.count() >= PAGES_EACH {
            let oldest = self.pages.iter().find(|page| page.person == person);
            if let Some((number, tell)) = oldest.map(|page| (page.number, page.tell.clone())) {
                let _ = tell.try_send(ToPage::Replaced.text());
                self.see_off(number, now);
            }
        }

        let (tell, told) = mpsc::channel(PAGE_QUEUE);
        let _ = tell.try_send(ToPage::Welcome { key, you: person }.text());
        let lines = self.chat.lines();
        let _ = tell.try_send(ToPage::Chat { all: true, lines }.text());
        let page = self.next_page;
        self.next_page += 1;
        self.pages.push(Page {
            number: page,
            person,
            tell,
        });
        if answer.send(Seen { page, told }).is_err() {
            // Gone while we were letting them in.
            self.see_off(page, now);
        }
        true
    }

    /// Forgets a page that closed. Returns whether it was still here.
    fn see_off(&mut self, page: u64, now: Instant) -> bool {
        let Some(place) = self.pages.iter().position(|one| one.number == page) else {
            return false;
        };
        let page = self.pages.remove(place);
        self.table.disconnected(page.person, now);
        true
    }

    /// Shows everybody the table as they may see it.
    fn show(&mut self) {
        let now = Instant::now();
        self.tell_all(now, |table, page| {
            ToPage::Table(Box::new(table.view(page.person, now))).text()
        });
    }

    /// Lets everybody hear a line. Returns whether somebody was seen off.
    fn pass_on(&mut self, line: Line, now: Instant) -> bool {
        let news = ToPage::Chat {
            all: false,
            lines: vec![line],
        };
        let news = news.text();
        self.tell_all(now, |_, _| news.clone())
    }

    fn tell(&self, page: u64, what: &ToPage) {
        if let Some(page) = self.pages.iter().find(|one| one.number == page) {
            let _ = page.tell.try_send(what.text());
        }
    }

    /// Tells every page something and sees off those that do not take it.
    /// Returns whether there were any.
    fn tell_all(&mut self, now: Instant, what: impl Fn(&Table, &Page) -> String) -> bool {
        let table = &self.table;
        let stuck: Vec<u64> = (self.pages.iter())
            .filter(|page| page.tell.try_send(what(table, page)).is_err())
            .map(|page| page.number)
            .collect();
        for page in &stuck {
            self.see_off(*page, now);
        }
        !stuck.is_empty()
    }
}

/// Keeps the bot told how the table stands, until the table closes: at every
/// change, now and then without one, and again when the bot does not answer.
async fn tell_bot(bot: Bot, mut reports: watch::Receiver<TableReport>, room: Room) {
    let mut retry = FIRST_RETRY;
    loop {
        let report = reports.borrow_and_update().clone();
        let closed = report.stage == Stage::Closed;
        match bot.table(&report).await {
            Ok(_) if closed => return,
            Ok(TableAnswer::Gone) => {
                let _ = room.0.send(ToRoom::Unwanted).await;
                return;
            }
            Ok(TableAnswer::Ok) => {
                retry = FIRST_RETRY;
                tokio::select! {
                    changed = reports.changed() => if changed.is_err() { return },
                    () = sleep(REMIND) => {}
                }
            }
            Err(error) => {
                warn!(
                    code = report.code,
                    "the bot does not take a report: {error}"
                );
                sleep(retry).await;
                retry = (retry * 2).min(LONGEST_RETRY);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::Value;
    use tokio::sync::{mpsc, oneshot, watch};
    use tokio::time::Instant;

    use super::{Asked, Keeper, PAGE_QUEUE, Pass, Seen, ToRoom};
    use crate::chat::Chat;
    use crate::files::Files;
    use crate::table::Table;

    fn enter(keeper: &mut Keeper, id: u64) -> Seen {
        let (answer, mut answered) = oneshot::channel();
        let name = format!("P{id}");
        let pass = Pass::Person { id, name };
        assert!(keeper.hear(ToRoom::Enter { pass, answer }));
        answered.try_recv().unwrap()
    }

    fn say(keeper: &mut Keeper, page: u64) -> bool {
        let text = "hey".to_owned();
        let asked = Asked::Say { text };
        keeper.hear(ToRoom::Ask { page, asked })
    }

    fn last(told: &mut mpsc::Receiver<String>) -> Value {
        let last = std::iter::from_fn(|| told.try_recv().ok()).last();
        serde_json::from_str(&last.unwrap()).unwrap()
    }

    #[tokio::test]
    async fn a_page_that_takes_no_chat_is_seen_off() {
        let folder = tempfile::tempdir().unwrap();
        let table = Table::open("code".to_owned(), None, 1, Instant::now());
        let mut keeper = Keeper {
            report: watch::channel(table.report()).0,
            table,
            chat: Chat::default(),
            files: Arc::new(Files::open(folder.path().to_owned()).await.unwrap()),
            pages: Vec::new(),
            next_page: 0,
        };
        let mut ann = enter(&mut keeper, 1);
        let bob = enter(&mut keeper, 2);
        while bob.told.len() < PAGE_QUEUE {
            keeper.show();
            last(&mut ann.told);
        }
        assert!(say(&mut keeper, ann.page), "the others have to see it");
        assert_eq!(last(&mut ann.told)["lines"][0]["text"], "hey");
        assert_eq!(keeper.pages.len(), 1);
        assert!(!say(&mut keeper, bob.page), "Bob is not here any more");
        assert!(!say(&mut keeper, ann.page), "a line is no change");
        assert_eq!(last(&mut ann.told)["type"], "chat");
    }
}
