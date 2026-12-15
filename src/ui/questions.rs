use super::*;
use crate::app::prompts::Question;
use uuid::Uuid;

pub(super) fn card(key: Uuid, questions: &[Question]) -> El {
    let ready = questions.iter().all(Question::ready);
    let title = if questions.len() == 1 {
        "Hermes has a question".to_owned()
    } else {
        format!("Hermes has {} questions", questions.len())
    };
    framed(
        col()
            .key(format!("clarify-{key}"))
            .padding(12.0)
            .gap(9.0)
            .fill(PANEL),
    )
    .child(label(title, STRONG, ACCENT))
    .child(
        el().key(format!("questions-{key}"))
            .w_full()
            .max_h(250.0)
            .scroll(ScrollSpec::default())
            .child(
                col().w_full().gap(14.0).pr(8.0).children(
                    questions
                        .iter()
                        .enumerate()
                        .map(|(index, q)| question(key, index, q)),
                ),
            ),
    )
    .child(
        row()
            .gap(8.0)
            .center_y()
            .child(
                button(
                    "skip-questions",
                    if questions.len() > 1 {
                        "Skip all"
                    } else {
                        "Skip"
                    },
                )
                .on_press(move |app: &mut Desktop| app.answer_questions(key, true)),
            )
            .child(spacer())
            .child(
                row()
                    .key("submit-questions")
                    .role("button")
                    .label("Answer")
                    .px(14.0)
                    .h(32.0)
                    .center()
                    .radius(7.0)
                    .fill(if ready { ACCENT } else { HOVER })
                    .disabled(!ready)
                    .on_press(move |app: &mut Desktop| app.answer_questions(key, false))
                    .child(label(
                        "Answer",
                        STRONG,
                        if ready { ON_ACCENT } else { QUIET },
                    )),
            ),
    )
}

fn question(key: Uuid, index: usize, q: &Question) -> El {
    let placeholder = if q.choices.is_empty() {
        "Your answer"
    } else if q.multiple {
        "Add another answer"
    } else {
        "Choose above or type an answer"
    };
    col()
        .w_full()
        .gap(6.0)
        .child(label(&q.label, STRONG, INK).wrap())
        .children(
            q.multiple
                .then(|| label("Select all that apply", BODY, MUTED)),
        )
        .children(q.choices.iter().enumerate().map(|(option, value)| {
            let picked = q.selected(option);
            row()
                .key(format!("choice-{key}-{index}-{option}"))
                .role("button")
                .label(if picked {
                    format!("{value}, selected")
                } else {
                    value.clone()
                })
                .w_full()
                .min_h(32.0)
                .px(10.0)
                .py(6.0)
                .gap(8.0)
                .center_y()
                .radius(7.0)
                .fill(if picked { ACCENT_SURFACE } else { HOVER })
                .hover_fill(if picked { ACCENT_SURFACE } else { STROKE })
                .on_press(move |app: &mut Desktop| {
                    if let Some(question) = app.question_mut(key, index) {
                        question.choose(option);
                    }
                })
                .child(
                    el().size(14.0, 14.0)
                        .center()
                        .radius(if q.multiple { 3.0 } else { 7.0 })
                        .border(1.0, if picked { ACCENT } else { QUIET })
                        .children(picked.then(|| glyph(&ic::CHECK, 12.0, ACCENT))),
                )
                .child(
                    label(value, BODY, if picked { ACCENT } else { INK })
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                )
        }))
        .child(
            framed(el().w_full().fill(CANVAS).px(10.0).py(8.0)).child(
                text_input(&q.edit, BODY)
                    .key(format!("answer-{key}-{index}"))
                    .label(q.label.clone())
                    .w_full()
                    .min_h(20.0)
                    .placeholder(placeholder, QUIET)
                    .color(INK)
                    .caret(ACCENT, ACCENT.alpha(0.25))
                    .on_edit_opt(move |app: &mut Desktop| {
                        Some(&mut app.question_mut(key, index)?.edit)
                    })
                    .on_submit(move |app: &mut Desktop, tx: &mut Tx| {
                        if !tx.key_repeat() {
                            app.answer_questions(key, false);
                        }
                    }),
            ),
        )
}
