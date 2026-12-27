//! The form that makes a voice from a selection in the editor.

use crate::job::Sample;
use crate::theme::{Palette, is_dark};
use crate::ui::button;
use ct_core::Voices;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_pilot::Tag;
use std::sync::Arc;

pub enum NewVoiceEvent {
    /// The voice is saved under this name.
    Saved(String),
    Closed,
}

pub struct NewVoice {
    voices: Arc<Voices>,
    sample: Sample,
    pub name: Entity<InputState>,
    pub text: Entity<TextareaState>,
    pub agreed: bool,
    saving: bool,
    pub trouble: Option<SharedString>,
    _enter: Subscription,
}

impl EventEmitter<NewVoiceEvent> for NewVoice {}

impl NewVoice {
    pub fn new(voices: Arc<Voices>, sample: Sample, window: &mut Window, cx: &mut Context<Self>) -> NewVoice {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Ana").default_value(sample.name.clone()));
        let text = cx.new(|cx| TextareaState::new(window, cx).placeholder("Write every word that is heard").default_value(sample.text.clone()));
        name.update(cx, |n, cx| n.focus(window, cx));
        let enter = cx.subscribe(&name, |this, _, e: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = e {
                this.save(cx);
            }
        });
        NewVoice { voices, sample, name, text, agreed: false, saving: false, trouble: None, _enter: enter }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let (name, text) = (self.name.read(cx).value().to_string(), self.text.read(cx).value().trim().to_string());
        self.trouble = if name.trim().is_empty() {
            Some("Give the voice a name.".into())
        } else if text.is_empty() {
            Some("Write what is said in the selection.".into())
        } else if !self.agreed {
            Some("A voice can only be made with the person's agreement.".into())
        } else {
            None
        };
        cx.notify();
        if self.trouble.is_some() {
            return;
        }
        self.saving = true;
        let (voices, sample) = (self.voices.clone(), self.sample.clone());
        let work = cx.background_executor().spawn(async move {
            voices.add(&name, &text, |to| ct_audio::write_wav(to, &sample.sound(), ct_voice::RATE))
        });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                match done {
                    Ok(name) => cx.emit(NewVoiceEvent::Saved(name)),
                    Err(e) => this.trouble = Some(format!("Could not save: {e}.").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for NewVoice {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = is_dark(window.appearance());
        let p = Palette::of(dark);
        let seconds = self.sample.seconds();
        let advice = if (5.0..=15.0).contains(&seconds) { "" } else { "  5 to 15 seconds work best." };
        let label = |s: &'static str| div().text_size(px(11.0)).text_color(p.secondary).child(s);
        div()
            .id("new-voice")
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x00000059))
            .flex()
            .items_center()
            .justify_center()
            // The editor behind must not take the keyboard back.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    cx.emit(NewVoiceEvent::Closed);
                }
            }))
            .child(
                div()
                    .w(px(440.0))
                    .p(px(20.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .rounded(px(10.0))
                    .bg(rgba(if dark { 0x323234FF } else { 0xFFFFFFFF }))
                    .border_1()
                    .border_color(p.separator)
                    .shadow_lg()
                    .child(
                        div()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("New Voice"))
                            .child(label("").child(format!("From the {seconds:.1} seconds selected.{advice}"))),
                    )
                    .child(div().flex().flex_col().gap(px(4.0)).child(label("Name")).child(Input::new(&self.name)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(label("What is said. Correct it if needed: the voice comes out better when every word is right."))
                            .child(div().rounded(px(5.0)).border_1().border_color(p.separator).child(Textarea::new(&self.text).appearance(false).h(px(110.0)))),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .child(Checkbox::new("agreed").label("This is my voice, or the person agreed to have it cloned").checked(self.agreed).on_click(cx.listener(
                                |this, on: &bool, _, cx| {
                                    this.agreed = *on;
                                    this.trouble = None;
                                    cx.notify();
                                },
                            )))
                            .tag("checkbox", "agreed", "This is my voice, or the person agreed to have it cloned"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().flex_1().min_w_0().text_size(px(11.0)).text_color(p.error).children(self.trouble.clone()))
                            .child(button("close-voice", "Cancel", p, false).on_click(cx.listener(|_, _, _, cx| cx.emit(NewVoiceEvent::Closed))))
                            .child(
                                button("save-voice", if self.saving { "Saving…" } else { "Create Voice" }, p, true)
                                    .when(!self.agreed, |s| s.opacity(0.5))
                                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                            ),
                    ),
            )
    }
}
