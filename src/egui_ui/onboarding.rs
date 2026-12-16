//! The first-launch questions answered in the window. Boot asks through [`Onboarding`] before
//! any `App` exists: its lines (including the Spotify pairing URL and code) become the
//! transcript, and a yes/no question waits until a button in the content area answers it.

use super::link::Shared;
use super::model::{OnboardingView, Question};
use crate::core::i18n::Language;
use crate::core::onboarding::{Onboarding, OnboardingAnswer, OnboardingPrompt};
use crate::core::source::Source;
use anyhow::{anyhow, Result};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::Duration;

pub struct Questions {
  shared: Arc<Shared>,
  language: Language,
  view: Mutex<OnboardingView>,
  replies_tx: mpsc::Sender<(u64, bool)>,
  replies: Mutex<mpsc::Receiver<(u64, bool)>>,
  next_seq: AtomicU64,
}

impl Questions {
  pub fn new(shared: Arc<Shared>, language: Language) -> Self {
    let (replies_tx, replies) = mpsc::channel();
    Questions {
      shared,
      language,
      view: Mutex::new(OnboardingView::default()),
      replies_tx,
      replies: Mutex::new(replies),
      next_seq: AtomicU64::new(0),
    }
  }

  /// Passes on the window's answer to the open question; any other answer is dropped.
  pub fn answer(&self, seq: u64, yes: bool) {
    let open = self.view().pending.as_ref().map(|question| question.seq);
    if open == Some(seq) {
      let _ = self.replies_tx.send((seq, yes));
    }
  }

  /// Shows a question with its own button labels (`yes`, `no`) and blocks until one answers:
  /// true for the first. Errors when the window closes first. Never call it on a runtime worker.
  pub fn ask_choice(&self, title: &str, body: &str, yes: &str, no: &str) -> Result<bool> {
    self.ask_with(
      title.to_owned(),
      body.to_owned(),
      String::new(),
      Some((yes.to_owned(), no.to_owned())),
    )
  }

  fn ask_with(
    &self,
    title: String,
    body: String,
    question: String,
    labels: Option<(String, String)>,
  ) -> Result<bool> {
    let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
    self.change(|view| {
      view.pending = Some(Question {
        seq,
        title,
        body,
        question,
        labels,
      });
    });
    let replies = self.replies.lock().unwrap_or_else(PoisonError::into_inner);
    let answer = loop {
      match replies.recv_timeout(Duration::from_millis(250)) {
        Ok((reply, yes)) if reply == seq => break Ok(yes),
        Ok(_stale) => {}
        Err(_) if self.shared.is_closed() => break Err(anyhow!("the window was closed")),
        Err(_) => {}
      }
    };
    drop(replies);
    self.change(|view| view.pending = None);
    answer
  }

  /// The window is closing.
  pub fn is_window_closed(&self) -> bool {
    self.shared.is_closed()
  }

  fn view(&self) -> std::sync::MutexGuard<'_, OnboardingView> {
    self.view.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// Changes the view and shows the result in the window.
  fn change(&self, change: impl FnOnce(&mut OnboardingView)) {
    let copy = {
      let mut view = self.view();
      change(&mut view);
      view.clone()
    };
    self
      .shared
      .update(|snapshot| snapshot.onboarding = Arc::new(copy));
  }
}

impl Onboarding for Questions {
  fn strings(&self) -> &'static crate::core::i18n::Strings {
    self.language.strings()
  }

  fn is_interactive(&self) -> bool {
    true
  }

  fn info(&self, text: &str) {
    self.change(|view| {
      view.transcript.push_str(text);
      view.transcript.push('\n');
    });
  }

  fn progress(&self, text: &str) {
    self.change(|view| view.transcript.push_str(text));
  }

  /// Blocks until a button answers; never call it on a runtime worker.
  fn ask(&self, prompt: &OnboardingPrompt) -> Result<OnboardingAnswer> {
    let OnboardingPrompt::Confirm {
      title,
      body,
      question,
    } = prompt.clone();
    let yes = self.ask_with(title, body, question, None)?;
    Ok(if yes {
      OnboardingAnswer::Yes
    } else {
      OnboardingAnswer::No
    })
  }

  /// The Spotify login needs no typed line (the pairing page does the work), so none is offered yet.
  fn prompt_line(&self, _prompt: &str) -> Result<String> {
    Err(anyhow!("this window cannot ask for a typed line yet"))
  }

  /// The window never offers a source choice: no answer means the first source, Spotify (the
  /// Local files list is the window's own and needs no source picked at first run).
  fn pick_sources(&self, _options: &[Source]) -> Result<Option<Vec<Source>>> {
    Ok(None)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn questions() -> Arc<Questions> {
    let shared = Shared::new(eframe::egui::Context::default());
    Arc::new(Questions::new(shared, Language::En))
  }

  fn confirm() -> OnboardingPrompt {
    OnboardingPrompt::Confirm {
      title: "T".into(),
      body: "B".into(),
      question: "Q?".into(),
    }
  }

  /// Waits for the window to be shown a question, as the UI thread would see it.
  fn open_question(questions: &Questions) -> Question {
    for _ in 0..500 {
      if let Some(question) = questions.shared.snapshot().onboarding.pending.clone() {
        return question;
      }
      std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no question was shown");
  }

  #[test]
  fn a_yes_in_the_window_answers_the_confirm_prompt_and_clears_the_question() {
    let questions = questions();
    let asker = {
      let questions = Arc::clone(&questions);
      std::thread::spawn(move || questions.ask(&confirm()))
    };
    let question = open_question(&questions);
    assert_eq!(
      (question.title.as_str(), question.question.as_str()),
      ("T", "Q?")
    );

    questions.answer(question.seq, true);

    assert_eq!(asker.join().unwrap().unwrap(), OnboardingAnswer::Yes);
    assert_eq!(questions.shared.snapshot().onboarding.pending, None);
  }

  #[test]
  fn a_choice_question_carries_its_button_labels_and_a_click_answers_it() {
    let questions = questions();
    let asker = {
      let questions = Arc::clone(&questions);
      std::thread::spawn(move || questions.ask_choice("T", "B", "Use it", "Keep"))
    };
    let question = open_question(&questions);
    assert_eq!(
      question.labels,
      Some(("Use it".to_owned(), "Keep".to_owned()))
    );
    questions.answer(question.seq, false);
    assert!(!asker.join().unwrap().unwrap());
  }

  #[test]
  fn a_no_answers_no() {
    let questions = questions();
    let asker = {
      let questions = Arc::clone(&questions);
      std::thread::spawn(move || questions.ask(&confirm()))
    };
    let question = open_question(&questions);
    questions.answer(question.seq, false);
    assert_eq!(asker.join().unwrap().unwrap(), OnboardingAnswer::No);
  }

  #[test]
  fn an_answer_to_another_question_is_ignored() {
    let questions = questions();
    let asker = {
      let questions = Arc::clone(&questions);
      std::thread::spawn(move || questions.ask(&confirm()))
    };
    let question = open_question(&questions);
    questions.answer(question.seq + 7, false);
    questions.answer(question.seq, true);
    assert_eq!(asker.join().unwrap().unwrap(), OnboardingAnswer::Yes);
  }

  #[test]
  fn closing_the_window_ends_a_waiting_question_with_an_error() {
    let questions = questions();
    let asker = {
      let questions = Arc::clone(&questions);
      std::thread::spawn(move || questions.ask(&confirm()))
    };
    open_question(&questions);
    questions.shared.close();
    assert!(asker.join().unwrap().is_err());
  }

  #[test]
  fn the_transcript_collects_lines_and_progress_for_the_window() {
    let questions = questions();
    questions.progress("Testing connection... ");
    questions.info("OK");
    questions.info("Open https://example.org and confirm the code ABCD");
    let snapshot = questions.shared.snapshot();
    assert_eq!(
      snapshot.onboarding.transcript,
      "Testing connection... OK\nOpen https://example.org and confirm the code ABCD\n"
    );
    assert_eq!(snapshot.onboarding.pending, None);
  }
}
