use super::*;

#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    Agents,
    Processes,
    Read {
        child: String,
        cursor: Option<String>,
    },
    Kill(String),
}

impl Action {
    fn request(&self, session: &str) -> (&'static str, Value) {
        match self {
            Self::Agents => ("subagent.list", json!({"session_id":session})),
            Self::Processes => ("process.list", json!({"session_id":session})),
            Self::Kill(id) => (
                "process.kill",
                json!({"session_id":session,"process_id":id}),
            ),
            Self::Read { child, cursor } => {
                let mut params =
                    json!({"session_id":session,"subagent_id":child,"order":"oldest","limit":200});
                if let Some(cursor) = cursor {
                    params["cursor"] = json!(cursor);
                }
                ("session.transcript", params)
            }
        }
    }
}

#[derive(Default)]
pub struct Tasks {
    owner: String,
    pub(super) due: f64,
    pub open: bool,
    pub agents: Vec<Agent>,
    pub reader: Option<Reader>,
    pub error: String,
    pub processes: Vec<Value>,
    pub expanded: bool,
    pub process: String,
    pub confirm: bool,
}

#[derive(Default)]
pub struct Agent {
    pub id: String,
    pub goal: String,
    pub status: String,
    pub tool: String,
    pub depth: usize,
    pub live: bool,
}

impl Agent {
    fn update(&mut self, row: &Value, live: bool) {
        for (name, target) in [("goal", &mut self.goal), ("last_tool", &mut self.tool)] {
            if !text(row, name).is_empty() {
                *target = text(row, name).to_owned();
            }
        }
        if !text(row, "tool_name").is_empty() {
            self.tool = text(row, "tool_name").into();
        }
        self.depth = row["depth"]
            .as_u64()
            .map_or(self.depth, |d| d.saturating_sub(1) as usize);
        self.live = live;
        self.status = row["status"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(if live { "running" } else { "completed" })
            .into();
    }
}

pub struct Reader {
    pub child: String,
    pub talk: Transcript,
    snapshot: Value,
    cursor: Option<String>,
    due: f64,
    pub error: String,
    pub loading: bool,
    was_live: bool,
}

impl Reader {
    fn new(owner: &str, child: &str) -> Self {
        Self {
            child: child.into(),
            talk: Transcript::new(format!("child-{owner}-{child}"), Vec::new()),
            snapshot: json!({"display_messages":[]}),
            cursor: None,
            due: 0.,
            error: String::new(),
            loading: true,
            was_live: false,
        }
    }

    fn page(&mut self, value: &Value, now: f64, profile: Option<&std::path::Path>) {
        self.error.clear();
        self.loading = false;
        let live = value["running"] == true;
        self.due = if live { now + 1.5 } else { f64::INFINITY };
        if value["available"] == false {
            self.error = if live {
                "Waiting for the first message…"
            } else {
                "Hermes has no saved transcript for this agent."
            }
            .into();
            return;
        }
        let rows = self.snapshot["display_messages"].as_array_mut().unwrap();
        let reset = value["reset"] == true || self.cursor.is_none();
        if reset {
            rows.clear();
        }
        let next = value["next_cursor"].as_str().map(str::to_owned);
        let incoming = value["rows"].as_array().map_or(&[][..], Vec::as_slice);
        if !incoming.is_empty() && next.is_some() && next != self.cursor {
            // Only an empty oldest-first page means we caught up, even for a closed child.
            self.due = 0.;
            self.loading = true;
        }
        self.cursor = next;
        if reset || !incoming.is_empty() || self.was_live != live {
            rows.extend_from_slice(incoming);
            self.talk =
                transcript::child_snapshot(&self.talk.session, &self.snapshot, profile, live);
        }
        self.was_live = live;
    }
}

impl Tasks {
    pub fn live(&self) -> usize {
        self.agents.iter().filter(|a| a.live).count()
    }

    pub fn select(&mut self, id: &str) {
        self.reader = Some(Reader::new(&self.owner, id));
    }

    fn agent(&mut self, id: &str) -> &mut Agent {
        if let Some(index) = self.agents.iter().position(|a| a.id == id) {
            return &mut self.agents[index];
        }
        self.agents.push(Agent {
            id: id.into(),
            ..Default::default()
        });
        self.agents.last_mut().unwrap()
    }

    pub(super) fn observe(&mut self, kind: &str, data: &Value) {
        let id = text(data, "subagent_id");
        if id.is_empty() {
            return;
        }
        let live = kind != "subagent.complete";
        self.agent(id).update(data, live);
        if !live
            && let Some(r) = &mut self.reader
            && r.child == id
        {
            r.due = 0.;
        }
    }

    fn roster(&mut self, value: &Value) {
        let rows = value["subagents"].as_array().map_or(&[][..], Vec::as_slice);
        for a in &mut self.agents {
            if a.live && !rows.iter().any(|r| r["subagent_id"] == a.id) {
                a.live = false;
                a.status = "finished".into();
                if let Some(r) = &mut self.reader
                    && r.child == a.id
                {
                    r.due = 0.;
                }
            }
        }
        for row in rows {
            let id = text(row, "subagent_id");
            if !id.is_empty() {
                if let Some(r) = &mut self.reader
                    && r.child == id
                    && !r.was_live
                    && !r.loading
                {
                    r.due = 0.;
                }
                self.agent(id).update(row, true);
            }
        }
    }

    pub(super) fn snapshot(
        &mut self,
        session: &str,
        stored: &str,
        db: Option<&rusqlite::Connection>,
    ) {
        if self.owner != session {
            *self = Self {
                owner: session.into(),
                ..Default::default()
            };
        }
        self.due = 0.;
        if let Some(db) = db
            && self.open
        {
            self.discover(db, stored);
        }
    }

    fn discover(&mut self, db: &rusqlite::Connection, stored: &str) {
        if let Ok(saved) = sidebar_state::subagents(db, stored) {
            for a in saved {
                if !self.agents.iter().any(|old| old.id == a.id) {
                    self.agents.push(a);
                }
            }
        }
    }

    pub(super) fn running_processes(&mut self, v: &Value) {
        self.processes = v["processes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["status"] == "running" && !text(p, "session_id").is_empty())
            .cloned()
            .collect();
        if !self
            .processes
            .iter()
            .any(|p| p["session_id"] == self.process)
        {
            self.process.clear();
            self.confirm = false;
        }
        if self.processes.is_empty() {
            self.expanded = false;
        }
    }
}

impl Desktop {
    pub fn toggle_agents(&mut self) {
        #[cfg(windows)]
        if self.browser.open && !self.browser.detached() {
            self.browser.hide();
            self.tasks.open = false;
        }
        self.tasks.open = !self.tasks.open;
        self.tasks.due = 0.;
        if self.tasks.open {
            self.refresh_agents();
        }
    }
    fn refresh_agents(&mut self) {
        self.tasks.due = 0.;
        if let (Some(db), Conversation::Chat(chat)) = (&self.history.db, &self.conversation) {
            self.tasks.discover(db, &chat.stored_id);
        }
        if let Some(r) = &mut self.tasks.reader {
            r.due = 0.;
        }
    }

    pub fn task_action(&mut self, action: Action) {
        let Some(session) = self.runtime_id().map(str::to_owned) else {
            return;
        };
        if !matches!(self.link, Link::Connected)
            || self
                .requests()
                .any(|r| matches!(r,Request::Task(s,a) if s==&session && *a==action))
        {
            return;
        }
        let (method, params) = action.request(&session);
        self.rpc(Request::Task(session, action), method, params);
    }

    pub(super) fn poll_tasks(&mut self, tx: &mut Tx) {
        let Conversation::Chat(chat) = &self.conversation else {
            return;
        };
        if self.clock >= self.tasks.due {
            let active = self.tasks.open
                || !matches!(chat.turn, Turn::Idle)
                || self.tasks.live() > 0
                || !self.tasks.processes.is_empty();
            self.tasks.due = self.clock + if active { 2. } else { 12. };
            self.task_action(Action::Agents);
            self.task_action(Action::Processes);
        }
        let mut due = self.tasks.due;
        if self.tasks.open
            && let Some(reader) = &mut self.tasks.reader
        {
            if self.clock >= reader.due {
                reader.due = f64::INFINITY;
                let action = Action::Read {
                    child: reader.child.clone(),
                    cursor: reader.cursor.clone(),
                };
                self.task_action(action);
            } else {
                due = due.min(reader.due);
            }
        }
        tx.wake_after(Duration::from_secs_f64((due - self.clock).max(0.)));
    }

    pub(super) fn task_result(
        &mut self,
        session: String,
        action: Action,
        result: Result<&Value, &str>,
    ) {
        if self.runtime_id() != Some(&session) {
            return;
        }
        let t = &mut self.tasks;
        match action {
            Action::Agents => {
                t.error = result.err().unwrap_or_default().into();
                if let Ok(v) = result {
                    t.roster(v);
                }
            }
            Action::Processes => t.running_processes(result.unwrap_or(&Value::Null)),
            Action::Read { child, cursor } => {
                let Some(r) = &mut t.reader else { return };
                if child != r.child || cursor != r.cursor {
                    return;
                }
                match result {
                    Ok(v) if v["subagent_id"] == child => {
                        r.page(v, self.clock, self.profile_home.as_deref())
                    }
                    _ => {
                        r.loading = false;
                        if t.agents.iter().any(|a| a.id == child && a.live) {
                            r.due = self.clock + 4.;
                        }
                        r.error = result
                            .err()
                            .unwrap_or("Unexpected transcript response")
                            .into();
                    }
                }
            }
            Action::Kill(_) => {
                t.due = 0.;
                t.confirm = false;
                match result {
                    Err(e) => self.error = Some(e.into()),
                    Ok(v) if v["error"].is_string() => self.error = Some(text(v, "error").into()),
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_running_processes_appear_in_dock() {
        let mut t = Tasks::default();
        t.observe(
            "subagent.start",
            &json!({"subagent_id":"a","goal":"Review"}),
        );
        t.running_processes(&json!({"processes":[{"session_id":"one","status":"exited"},{"session_id":"two","status":"running"}]}));
        assert_eq!(t.processes.len(), 1);
        t.expanded = true;
        t.process = "two".into();
        t.confirm = true;
        t.running_processes(&json!({"processes":[{"session_id":"two","status":"exited"}]}));
        assert!(t.processes.is_empty() && !t.expanded && !t.confirm);
        assert_eq!(t.live(), 1);
        t.observe(
            "subagent.complete",
            &json!({"subagent_id":"a","status":"failed"}),
        );
        t.roster(&json!({"subagents":[]}));
        assert_eq!(t.live(), 0);
        assert_eq!(t.agents[0].goal, "Review");
        assert_eq!(t.agents[0].status, "failed");
    }

    #[test]
    fn history_is_scoped_to_the_delegating_parent() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(r#"CREATE TABLE sessions(id TEXT PRIMARY KEY, parent_session_id TEXT, source TEXT,model_config TEXT, end_reason TEXT, title TEXT,model TEXT,tool_call_count INTEGER,started_at REAL);
        INSERT INTO sessions VALUES
        ('chat',NULL,'cli','{}','compression',NULL,NULL,0,1),
        ('new','chat','cli','{}',NULL,NULL,NULL,0,4),
        ('first','chat','subagent','{"_subagent_id":"a","_delegate_from":"chat"}','agent_close','Review','model',5,2),
        ('second','first','subagent','{"_subagent_id":"b","_delegate_from":"first"}','failed',NULL,NULL,0,3),
        ('other','chat','subagent','{"_subagent_id":"x","_delegate_from":"foreign"}',NULL,NULL,NULL,0,3),
        ('branch','chat','cli','{"_branched_from":"chat"}',NULL,NULL,NULL,0,4);"#).unwrap();
        let mut tasks = Tasks::default();
        tasks.snapshot("runtime", "new", Some(&db));
        tasks.discover(&db, "new");
        assert_eq!(tasks.agents.len(), 2);
        assert_eq!(tasks.agents[0].depth, 1);
        assert_eq!(tasks.agents[1].id, "a");
        tasks.select("b");
        tasks.snapshot("different", "branch", Some(&db));
        tasks.discover(&db, "branch");
        assert!(tasks.agents.is_empty() && tasks.reader.is_none());
    }

    #[test]
    fn completion_without_another_row_seals_the_child_reply() {
        let mut r = Reader::new("parent", "child");
        r.page(&json!({"running":true,"next_cursor":"last","rows":[
            {"role":"user","text":"Check the totals"},
            {"role":"tool","tool_call_id":"read","name":"read_file","args":{"path":"scores.csv"}},
            {"role":"assistant","text":"Done"}
        ]}),1.,None);
        r.page(
            &json!({"running":false,"next_cursor":"last","rows":[]}),
            2.,
            None,
        );
        let Some(Message::Assistant(reply)) = r.talk.messages.last() else {
            panic!()
        };
        assert!(reply.completed.is_some());
        assert_eq!(reply.parts.len(), 2);
        assert!(r.due.is_infinite());
    }

    #[test]
    fn internal_reports_do_not_become_user_turns() {
        let report = "[ASYNC DELEGATION BATCH COMPLETE — test]\nPrivate instructions";
        let talk = transcript::from_snapshot(
            "chat",
            &json!({"display_messages":[
                {"role":"user","text":"Review the data"},
                {"role":"user","text":report},
                {"role":"user","display_kind":"process_complete","text":"Process ended"}
            ]}),
            None,
        );
        assert_eq!(talk.messages.len(), 1);
        assert!(
            transcript::current_input(&[json!({"status":"started","text":report})], None).is_none()
        );
    }

    #[test]
    fn child_pages_append_reset_and_finish() {
        let mut r = Reader::new("parent", "a");
        r.page(&json!({"available":true,"reset":true,"rows":[{"role":"user","text":"Read this"}],"next_cursor":"p1","running":true}),1.,None);
        assert_eq!(r.talk.messages.len(), 1);
        r.page(&json!({"rows":[{"role":"assistant","text":"Reading"}],"next_cursor":"p2","running":true}),2.,None);
        assert_eq!(r.talk.messages.len(), 2);
        r.page(
            &json!({"rows":[],"next_cursor":"p2","running":true}),
            3.,
            None,
        );
        assert!(r.due > 3. && r.due.is_finite());
        r.page(&json!({"reset":true,"rows":[{"role":"assistant","text":"Done"}],"next_cursor":"p3","running":false}),4.,None);
        assert_eq!(r.talk.messages.len(), 1);
        r.page(
            &json!({"rows":[],"next_cursor":"p3","running":false}),
            5.,
            None,
        );
        assert!(!r.loading && r.due.is_infinite());
    }

    #[cfg(windows)]
    #[test]
    fn switching_agents_discards_late_pages_without_attaching() {
        let (connection, commands) = Connection::for_test();
        let mut app = Desktop::new();
        app.connection = Some(connection);
        app.link = Link::Connected;
        let mut tx = Tx::default();
        app.open_snapshot(
            &json!({"session_id":"live","stored_session_id":"stored"}),
            "",
            true,
            &mut tx,
        );
        app.tasks.open = true;
        app.tasks.select("first");
        app.poll_tasks(&mut tx);
        let read = commands
            .try_iter()
            .map(|c| c.encode())
            .find(|r| r["method"] == "session.transcript")
            .unwrap();
        assert_eq!(read["params"]["session_id"], "live");
        assert_eq!(read["params"]["subagent_id"], "first");
        app.tasks.select("second");
        app.handle(json!({"id":read["id"],"result":{"subagent_id":"first","rows":[{"role":"assistant","text":"wrong"}]}}),&mut tx);
        assert!(app.tasks.reader.as_ref().unwrap().talk.messages.is_empty());
        assert_eq!(app.runtime_id(), Some("live"));
    }
}
