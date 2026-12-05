use anyhow::{Error, Result, anyhow};
use brass_poolrooms::chrome;
use crossbeam_channel::{Receiver, TryRecvError};
use egui::{Id, Key, Modal, TextEdit, Ui};
use eternalist_apps::LivingWait;

use crate::{
    bookkeeper::Bookkeeper,
    commands::{Edict, canon},
};

pub struct Entry {
    number: String,
    description: String,
    state: State,
}

enum State {
    Editing { fault: Option<Error>, focus: bool },
    Checking(Receiver<Result<()>>),
}

impl Entry {
    pub fn open() -> Self {
        Self {
            number: String::new(),
            description: String::new(),
            state: State::Editing {
                fault: None,
                focus: true,
            },
        }
    }

    pub fn settle(&mut self) -> bool {
        let State::Checking(reply) = &self.state else {
            return false;
        };
        let fault = match reply.try_recv() {
            Ok(Ok(())) => return true,
            Ok(Err(fault)) => fault,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => anyhow!("Could not finish checking the parcel."),
        };
        self.reject(fault);
        false
    }

    fn reject(&mut self, fault: Error) {
        self.state = State::Editing {
            fault: Some(fault),
            focus: true,
        };
    }

    pub fn draw(
        &mut self,
        ui: &Ui,
        book: &Bookkeeper,
        wait: &mut LivingWait,
        uncovered: bool,
    ) -> bool {
        let modal = Modal::new(Id::new("add-parcel")).show(ui.ctx(), |ui| {
            if ui.is_sizing_pass() {
                ui.ctx()
                    .request_discard("Size the parcel entry before presenting it");
            }
            ui.set_width((ui.ctx().content_rect().width() - 40.0).clamp(1.0, 330.0));
            ui.label(chrome::title(canon().spec(Edict::AddParcel).label()));
            ui.add_space(4.0);
            match &mut self.state {
                State::Editing { fault, focus } => edit(
                    ui,
                    &mut self.number,
                    &mut self.description,
                    fault.as_ref(),
                    focus,
                    uncovered,
                ),
                State::Checking(_) => {
                    ui.label(chrome::muted("Tracking number"));
                    ui.monospace(&self.number);
                    ui.add_space(4.0);
                    let checking = ui.label("Checking tracking…");
                    if uncovered {
                        wait.claim(checking.rect);
                    }
                    Action::Stay
                }
            }
        });
        if !uncovered || matches!(self.state, State::Checking(_)) {
            return false;
        }
        if modal.should_close() || modal.inner == Action::Cancel {
            return true;
        }
        if modal.inner == Action::Submit {
            match book.add(self.number.clone(), self.description.clone()) {
                Ok(reply) => self.state = State::Checking(reply),
                Err(fault) => self.reject(fault),
            }
            ui.ctx().request_repaint();
        }
        false
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Action {
    Stay,
    Cancel,
    Submit,
}

fn edit(
    ui: &mut Ui,
    number: &mut String,
    description: &mut String,
    fault: Option<&Error>,
    focus: &mut bool,
    uncovered: bool,
) -> Action {
    let label = ui.label(chrome::muted("Tracking number"));
    let field = ui
        .add(TextEdit::singleline(number).desired_width(ui.available_width()))
        .labelled_by(label.id);
    if *focus && uncovered && ui.is_visible() {
        field.request_focus();
        ui.ctx().request_repaint();
        *focus = false;
    }
    #[cfg(feature = "egui-test")]
    if ui.is_visible() {
        eternalist_apps::witness::response(ui, trackie_contract::ADD_NUMBER, &field);
    }
    let label = ui.label(chrome::muted("Description, if you like"));
    let described = ui
        .add(TextEdit::singleline(description).desired_width(ui.available_width()))
        .labelled_by(label.id);
    if let Some(fault) = fault {
        let message = ui.label(
            chrome::TypeRole::Body
                .text(format!("{fault:#}"))
                .color(chrome::HOT),
        );
        #[cfg(feature = "egui-test")]
        if ui.is_visible() {
            eternalist_apps::witness::anchor(ui, trackie_contract::ADD_FAULT, message.rect);
        }
        #[cfg(not(feature = "egui-test"))]
        let _ = message;
    }
    let entered = (field.lost_focus() || described.lost_focus())
        && ui.input(|input| input.key_pressed(Key::Enter));
    let ready = !number.trim().is_empty();
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let add = ui.add_enabled(ready, egui::Button::new("Add"));
        let cancel = ui.button("Cancel");
        if ready && (entered || chrome::exact_activation(ui, &add)) {
            Action::Submit
        } else if chrome::exact_activation(ui, &cancel) {
            Action::Cancel
        } else {
            if entered {
                field.request_focus();
            }
            Action::Stay
        }
    })
    .inner
}
