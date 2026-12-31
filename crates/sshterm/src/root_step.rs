//! "Send root password" (AUTO-107, issue #292; review ROOT_PASSWORD_R1): when a session that becomes root after sign-in may
//! offer to send the saved root password into the terminal. No UI and no secret here: the pane says what it shows, and
//! this says whether there is a button and whether a press still counts.
//!
//! Whoever controls the account on the server can imitate the question. What is checked: that the line comes from the
//! command MyXterm started ([`Mark`]), that it is the whole question of `su` or `sudo` and nothing else, that nobody has
//! typed anything, and that it is still the same moment when the password goes out.
//!
//! Accepted (review ROOT_PASSWORD_R2): `sudo` that asks for no password starts root's shell at once. Another user of that
//! host who reads the mark from the process list and may write to this terminal can then imitate the question, and a press
//! types the password at root's prompt. That user doesn't get to read it, and an echo is blanked and kept out of the log, but
//! it can end up in root's own command history.

use myxterm_terminal::question::Question;
use std::time::{Duration, Instant};

/// No output for this long before the button comes.
pub const QUIET: Duration = Duration::from_millis(300);
/// A press before this was meant for something else.
pub const DEAD: Duration = Duration::from_millis(500);
/// On PROD the second press comes within this time after the first.
pub const SECOND_PRESS: Duration = Duration::from_secs(10);
/// From the press until the password is written: the vault may ask a question of its own.
pub const PRESS_HOLDS: Duration = Duration::from_secs(30);
/// Nobody presses: the person types.
pub const OFFER_HOLDS: Duration = Duration::from_secs(120);
/// No question for this long, or after so much output: none is looked for any more.
pub const LOOK_FOR: Duration = Duration::from_secs(60);
pub const LOOK_BYTES: u64 = 64 * 1024;
/// A wrong password is answered within this time (PAM waits two or three seconds).
pub const ANSWER: Duration = Duration::from_secs(10);

/// The command after sign-in. Nothing else is ever offered a password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// `su -`: root's password.
    Su,
    /// `sudo -i`: the password of the login.
    Sudo,
}

impl How {
    /// The session's command, compared as a whole.
    pub fn of(command: &str) -> Option<How> {
        match command {
            "su -" => Some(How::Su),
            "sudo -i" => Some(How::Sudo),
            _ => None,
        }
    }
}

/// Text that only this connection's command knows. It proves that the line comes from the command MyXterm started, not
/// that `su` or `sudo` is the real one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark(String);

impl Mark {
    /// `random`: 64 bits of this connection's own.
    pub fn new(random: [u8; 8]) -> Mark {
        let hex: String = random.iter().map(|b| format!("{b:02x}")).collect();
        Mark(format!("[MyXterm {hex}]"))
    }

    /// What the server runs. The mark is hexadecimal and fixed text, so nothing in it means anything to a shell.
    pub fn command(&self, how: How) -> String {
        match how {
            // Not a POSIX shell: the mark doesn't come, and there is no button.
            How::Su => format!("printf '%s\\n' '{}'; exec su -", self.0),
            How::Sudo => format!("sudo -p '{} password for %p: ' -i", self.0),
        }
    }
}

/// `su`'s own question, as Linux-PAM, shadow, BusyBox and the BSDs write it. The whole line has to be one of these: a line
/// that only ends like one can be `ssh`'s or `mysql`'s question for somebody else's password.
const SU_ASKS: &[&str] = &[
    "Password:",
    "Passwort:",
    "Contraseña:",
    "Mot de passe :",
    "Mot de passe\u{a0}:",
    "Senha:",
    "Palavra-passe:",
    "Пароль:",
    "密码：",
    "密码:",
    "密碼：",
    "密碼:",
    "パスワード:",
    "パスワード：",
    "암호:",
    "Wachtwoord:",
    "Hasło:",
    "Heslo:",
    "Lösenord:",
    "Parola:",
    "Salasana:",
    "Jelszó:",
];

/// The pane at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moment {
    /// Which connection of the tab this is.
    pub connection: u64,
    /// `Session::received` and `Session::inputs`.
    pub output: u64,
    pub inputs: u64,
    pub question: Question,
    /// The pane is on screen.
    pub on_screen: bool,
}

/// Why there is no button, once it can't come any more. The text for the pane is the app's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Something was typed, pasted or sent to the server.
    Typed,
    /// No question that is `su`'s or `sudo`'s own.
    NoQuestion,
    /// The question stood there for too long.
    TooLate,
    /// It was sent once.
    Sent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Offer {
    moment: Moment,
    since: Instant,
    /// The first press on PROD.
    pressed: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Waiting,
    Offered(Offer),
    Over(Why),
}

/// What a press came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Press {
    /// Nothing: too early, or the moment has passed.
    No,
    /// PROD: once more.
    Again,
    /// The password may be fetched. It is sent only if [`RootStep::still`] says yes to this.
    Go(Pressed),
}

/// One press and the moment it was made in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pressed {
    offer: Offer,
    at: Instant,
}

/// What became of the password that was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Refused: it is not offered again until it is changed.
    Refused,
    Worked,
    /// The connection ended before that was known.
    Unknown,
}

/// One connection of a session that becomes root after sign-in.
#[derive(Debug)]
pub struct RootStep {
    how: How,
    mark: Mark,
    user: String,
    /// When the server had signed the person in.
    began: Instant,
    state: State,
    output: u64,
    inputs: u64,
    last_output: Instant,
    sent: Option<Instant>,
}

impl RootStep {
    /// `user`: the login's name. `None` where nothing can be offered: `su -` as root asks nothing.
    pub fn new(how: How, mark: Mark, user: &str, now: Instant) -> Option<RootStep> {
        if user.is_empty() || (how == How::Su && user == "root") {
            return None;
        }
        Some(RootStep {
            how,
            mark,
            user: user.to_string(),
            began: now,
            state: State::Waiting,
            output: 0,
            inputs: 0,
            last_output: now,
            sent: None,
        })
    }

    pub fn how(&self) -> How {
        self.how
    }

    /// Follows the session's counters (`Session::received`, `Session::inputs`): asked when there was output, and before
    /// everything below. After output the button goes; it may come back when it is quiet again. After input that isn't
    /// the terminal's own answer to the server (a key, a paste, a snippet, input for several panes, a file transfer) the
    /// person does it.
    pub fn follow(&mut self, output: u64, inputs: u64, now: Instant) {
        if inputs != self.inputs {
            self.inputs = inputs;
            if !matches!(self.state, State::Over(_)) {
                self.state = State::Over(Why::Typed);
            }
        }
        if output == self.output {
            return;
        }
        self.output = output;
        self.last_output = now;
        if matches!(self.state, State::Offered(_)) {
            self.state = State::Waiting;
        }
        if self.state == State::Waiting && output > LOOK_BYTES {
            self.state = State::Over(Why::NoQuestion);
        }
    }

    /// When to look at the pane next; `None`: never again, so no timer runs. After output this is asked anew.
    pub fn look_at(&self) -> Option<Instant> {
        match &self.state {
            State::Waiting => Some(self.last_output + QUIET),
            State::Offered(o) => Some(o.since + OFFER_HOLDS),
            State::Over(_) => self.sent.map(|t| t + ANSWER),
        }
    }

    /// Looks at the pane. Whether there is a button now.
    pub fn look(&mut self, m: &Moment, now: Instant) -> bool {
        self.follow(m.output, m.inputs, now);
        match &self.state {
            State::Over(_) => return false,
            State::Offered(o) if now.saturating_duration_since(o.since) >= OFFER_HOLDS => {
                self.state = State::Over(Why::TooLate);
                return false;
            }
            State::Offered(o) => {
                if o.moment == *m {
                    return true;
                }
                self.state = State::Waiting;
            }
            State::Waiting => {}
        }
        if now.saturating_duration_since(self.began) >= LOOK_FOR {
            self.state = State::Over(Why::NoQuestion);
            return false;
        }
        let quiet = now.saturating_duration_since(self.last_output) >= QUIET;
        if !quiet || !self.asks(m) {
            return false;
        }
        self.state = State::Offered(Offer {
            moment: m.clone(),
            since: now,
            pressed: None,
        });
        true
    }

    /// Whether the question is there, whole, with the cursor right behind it.
    fn asks(&self, m: &Moment) -> bool {
        let q = &m.question;
        if !m.on_screen || !q.in_view || q.more {
            return false;
        }
        match self.how {
            How::Sudo => q.line == format!("{} password for {}: ", self.mark.0, self.user),
            How::Su => {
                let line = q.line.strip_suffix(' ').unwrap_or(&q.line);
                q.above == self.mark.0 && SU_ASKS.contains(&line)
            }
        }
    }

    /// Whether the button is there, and whether it waits for the second press.
    pub fn offered(&self) -> Option<bool> {
        match &self.state {
            State::Offered(o) => Some(o.pressed.is_some()),
            _ => None,
        }
    }

    pub fn why_not(&self) -> Option<Why> {
        match self.state {
            State::Over(w) => Some(w),
            _ => None,
        }
    }

    /// A person pressed the button.
    pub fn press(&mut self, prod: bool, m: &Moment, now: Instant) -> Press {
        self.follow(m.output, m.inputs, now);
        let State::Offered(o) = &mut self.state else {
            return Press::No;
        };
        if o.moment != *m {
            self.state = State::Waiting;
            return Press::No;
        }
        let since = |t: Instant| now.saturating_duration_since(t);
        if since(o.since) < DEAD || since(o.since) >= OFFER_HOLDS {
            return Press::No;
        }
        if prod {
            match o.pressed {
                Some(t) if since(t) < DEAD => return Press::No,
                Some(t) if since(t) <= SECOND_PRESS => {}
                _ => {
                    o.pressed = Some(now);
                    return Press::Again;
                }
            }
        }
        let offer = o.clone();
        Press::Go(Pressed { offer, at: now })
    }

    /// The password is there: whether it is still the moment of the press. A yes is given once, and then the password
    /// must be written at once.
    pub fn still(&mut self, p: &Pressed, m: &Moment, now: Instant) -> bool {
        self.follow(m.output, m.inputs, now);
        let same = matches!(&self.state, State::Offered(o) if o.since == p.offer.since);
        let good =
            same && p.offer.moment == *m && now.saturating_duration_since(p.at) < PRESS_HOLDS;
        if good {
            self.state = State::Over(Why::Sent);
            self.sent = Some(now);
        }
        good
    }

    /// After the password was sent: what the pane shows, now and at [`Self::look_at`]. `None`: not known yet, or known
    /// before.
    pub fn outcome(&mut self, m: &Moment, now: Instant) -> Option<Outcome> {
        let sent = self.sent?;
        self.follow(m.output, m.inputs, now);
        // `sudo` asks again. The question that was answered stands there until the server says something.
        let again = self.how == How::Sudo && self.last_output > sent && self.asks(m);
        let out = if again {
            Outcome::Refused
        } else if now.saturating_duration_since(sent) >= ANSWER {
            Outcome::Worked
        } else {
            return None;
        };
        self.sent = None;
        Some(out)
    }

    /// The channel ended. `status`: the command's, if the server said one.
    pub fn ended(&mut self, status: Option<u32>, now: Instant) -> Option<Outcome> {
        let sent = self.sent.take()?;
        let soon = now.saturating_duration_since(sent) < ANSWER;
        Some(match status {
            // `su` and `sudo` go away with a code of their own when the password is wrong.
            Some(s) if s != 0 && soon => Outcome::Refused,
            _ if soon => Outcome::Unknown,
            _ => Outcome::Worked,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RANDOM: [u8; 8] = [0x5f, 0x0c, 0, 1, 2, 3, 4, 0xff];
    const MS: Duration = Duration::from_millis(1);

    fn mark() -> Mark {
        Mark::new(RANDOM)
    }

    fn sudo_asks() -> String {
        format!("{} password for ops: ", mark().0)
    }

    /// A pane where `line` stands behind `bytes` of output.
    fn moment(above: &str, line: &str, bytes: u64) -> Moment {
        Moment {
            connection: 1,
            output: bytes,
            inputs: 0,
            question: Question {
                row: 3,
                col: line.chars().count(),
                line: line.into(),
                more: false,
                above: above.into(),
                in_view: true,
            },
            on_screen: true,
        }
    }

    fn asks(how: How, bytes: u64) -> Moment {
        match how {
            How::Su => moment(&mark().0, "Password: ", bytes),
            How::Sudo => moment("", &sudo_asks(), bytes),
        }
    }

    /// Offered since `now - DEAD`.
    fn offered(how: How) -> (RootStep, Instant) {
        let t = Instant::now();
        let mut s = RootStep::new(how, mark(), "ops", t).expect("a step");
        s.follow(40, 0, t);
        assert!(!s.look(&asks(how, 40), t + 299 * MS), "too soon");
        assert!(s.look(&asks(how, 40), t + QUIET));
        (s, t + QUIET + DEAD)
    }

    #[test]
    fn the_commands_are_the_two_of_the_editor() {
        assert_eq!(How::of("su -"), Some(How::Su));
        assert_eq!(How::of("sudo -i"), Some(How::Sudo));
        for other in ["su", "su - ", "sudo -i; id", "sudo -s", "su - admin", ""] {
            assert_eq!(How::of(other), None, "{other}");
        }
        assert_eq!(
            mark().command(How::Sudo),
            "sudo -p '[MyXterm 5f0c0001020304ff] password for %p: ' -i"
        );
        assert_eq!(
            mark().command(How::Su),
            "printf '%s\\n' '[MyXterm 5f0c0001020304ff]'; exec su -"
        );
        let now = Instant::now();
        assert!(RootStep::new(How::Su, mark(), "root", now).is_none());
        assert!(RootStep::new(How::Sudo, mark(), "", now).is_none());
    }

    /// Only the whole question counts, with the mark, for this login, and the cursor right behind it.
    #[test]
    fn another_question_gets_no_button() {
        let (m, own) = (mark().0, sudo_asks());
        let other = own.replace("ops", "root");
        let looks = |how, above: &str, line: &str| {
            let t = Instant::now();
            let mut s = RootStep::new(how, mark(), "ops", t).expect("a step");
            s.look(&moment(above, line, 0), t + QUIET)
        };
        assert!(looks(How::Sudo, "", &own));
        assert!(looks(How::Su, &m, "Password: ") && looks(How::Su, &m, "密码："));
        for line in [
            "Password: ",
            "[sudo] password for ops: ",
            &other,
            own.trim_end(),
            &format!("x {own}"),
        ] {
            assert!(!looks(How::Sudo, &m, line), "{line}");
        }
        for (above, line) in [
            ("", "Password: "),
            ("[MyXterm 0000000000000000]", "Password: "),
            (&m[..], "admin@db2's password: "),
            (&m, "Enter password: "),
            (&m, "Verified. Password: "),
            (&m, "Password:  "),
            (&m, "# "),
        ] {
            assert!(!looks(How::Su, above, line), "{above} {line}");
        }
    }

    /// ROOT_PASSWORD_R1 M4: each part of the moment alone takes the button away, at the press and after the vault.
    #[test]
    fn a_press_counts_only_in_its_own_moment() {
        let good = asks(How::Sudo, 40);
        type Change = (&'static str, fn(&mut Moment));
        let changes: [Change; 8] = [
            ("connection", |m| m.connection = 2),
            ("output", |m| m.output = 41),
            ("input", |m| m.inputs = 1),
            ("cursor", |m| m.question.row = 4),
            ("line", |m| m.question.line.truncate(5)),
            ("behind", |m| m.question.more = true),
            ("out of view", |m| m.question.in_view = false),
            ("another tab", |m| m.on_screen = false),
        ];
        for (what, change) in changes {
            let mut m = good.clone();
            change(&mut m);
            let (mut s, t) = offered(How::Sudo);
            assert_eq!(s.press(false, &m, t), Press::No, "{what}");
            let (mut s, t) = offered(How::Sudo);
            let Press::Go(p) = s.press(false, &good, t) else {
                panic!("pressed")
            };
            assert!(!s.still(&p, &m, t + MS), "{what}");
            assert_eq!(s.outcome(&m, t + ANSWER), None, "nothing was sent");
        }
        let (mut s, t) = offered(How::Sudo);
        let Press::Go(p) = s.press(false, &good, t) else {
            panic!("pressed")
        };
        assert!(
            !s.still(&p, &good, t + PRESS_HOLDS),
            "the vault took too long"
        );
        assert!(s.still(&p, &good, t + PRESS_HOLDS - MS));
        assert!(!s.still(&p, &good, t + PRESS_HOLDS - MS), "once");
        assert_eq!(s.why_not(), Some(Why::Sent));
        assert_eq!(s.press(false, &good, t + PRESS_HOLDS), Press::No);
    }

    /// Typed is for good; after output it is looked at again when it is quiet.
    #[test]
    fn output_takes_the_button_away_for_a_moment_and_input_for_good() {
        let (mut s, t) = offered(How::Sudo);
        s.follow(45, 0, t);
        assert_eq!(s.offered(), None);
        assert_eq!(s.look_at(), Some(t + QUIET));
        let mut m = asks(How::Sudo, 45);
        assert!(s.look(&m, t + QUIET));
        m.inputs = 1;
        assert!(!s.look(&m, t + QUIET * 2));
        assert_eq!((s.why_not(), s.look_at()), (Some(Why::Typed), None));
        // The very same text, drawn again between the press and the vault's answer, is another moment, too.
        let (mut s, t) = offered(How::Sudo);
        let Press::Go(p) = s.press(false, &asks(How::Sudo, 40), t) else {
            panic!("pressed")
        };
        s.follow(80, 0, t);
        assert!(s.look(&asks(How::Sudo, 80), t + QUIET), "a new offer");
        assert!(!s.still(&p, &asks(How::Sudo, 80), t + QUIET));
        assert!(!s.still(&p, &asks(How::Sudo, 40), t + QUIET));
    }

    #[test]
    fn a_press_is_dead_at_first_and_on_prod_there_are_two() {
        let m = asks(How::Sudo, 40);
        let (mut s, t) = offered(How::Sudo);
        assert_eq!(s.press(false, &m, t - MS), Press::No);
        assert_eq!(s.press(true, &m, t), Press::Again);
        assert_eq!(s.offered(), Some(true));
        assert_eq!(
            s.press(true, &m, t + DEAD - MS),
            Press::No,
            "a double click"
        );
        assert_eq!(
            s.press(true, &m, t + SECOND_PRESS + MS),
            Press::Again,
            "too late: this is a first one"
        );
        let t = t + SECOND_PRESS + MS;
        assert!(matches!(s.press(true, &m, t + DEAD), Press::Go(_)));
    }

    /// S4, S5: the offer and the looking end, and then no timer runs.
    #[test]
    fn it_ends_by_itself() {
        let (mut s, t) = offered(How::Sudo);
        assert!(!s.look(&asks(How::Sudo, 40), t + OFFER_HOLDS));
        assert_eq!((s.why_not(), s.look_at()), (Some(Why::TooLate), None));

        let t = Instant::now();
        let mut s = RootStep::new(How::Sudo, mark(), "ops", t).expect("a step");
        assert!(!s.look(&moment("", "$ ", 0), t + LOOK_FOR));
        assert_eq!((s.why_not(), s.look_at()), (Some(Why::NoQuestion), None));

        let mut s = RootStep::new(How::Sudo, mark(), "ops", t).expect("a step");
        s.follow(LOOK_BYTES + 1, 0, t);
        assert_eq!((s.why_not(), s.look_at()), (Some(Why::NoQuestion), None));
    }

    /// M6: what a wrong password looks like, for each command, and what nobody knows.
    #[test]
    fn it_knows_what_became_of_it() {
        let sent = |how: How| {
            let (mut s, t) = offered(how);
            let m = asks(how, 40);
            let Press::Go(p) = s.press(false, &m, t) else {
                panic!("pressed")
            };
            assert!(s.still(&p, &m, t));
            assert_eq!(s.outcome(&m, t + MS), None, "the answered question");
            (s, t)
        };
        let second = Duration::from_secs(1);
        let (mut s, t) = sent(How::Sudo);
        let mut again = moment("Sorry, try again.", &sudo_asks(), 100);
        again.inputs = 1;
        assert_eq!(s.outcome(&again, t + second), Some(Outcome::Refused));
        assert_eq!(s.outcome(&again, t + ANSWER), None, "said once");

        for how in [How::Su, How::Sudo] {
            for (status, after, out) in [
                (Some(1), second, Outcome::Refused),
                (Some(0), second, Outcome::Unknown),
                (None, second, Outcome::Unknown),
                (Some(1), ANSWER, Outcome::Worked),
            ] {
                let (mut s, t) = sent(how);
                assert_eq!(s.ended(status, t + after), Some(out), "{how:?} {status:?}");
                assert_eq!(s.ended(status, t + after), None);
            }
            let (mut s, t) = sent(how);
            assert_eq!(s.outcome(&moment("", "# ", 70), t + second), None);
            let known = s.outcome(&moment("", "# ", 70), t + ANSWER);
            assert_eq!(known, Some(Outcome::Worked));
            assert_eq!(s.look_at(), None);
        }
        let (mut s, t) = offered(How::Su);
        assert_eq!(s.ended(Some(1), t), None, "nothing was sent");
    }
}
