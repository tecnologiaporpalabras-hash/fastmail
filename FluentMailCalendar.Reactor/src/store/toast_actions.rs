//! Aviso del correo nuevo y lo que hacen sus botones: archivar, marcar como leido o contestar una
//! invitacion sin abrir la ventana. Las pulsaciones llegan con la app abierta.

use std::sync::Arc;

use super::{
    AppState, BodyState, Severity, account_by_id, body_key, cache_body, event_edit, move_in_account, mutate, read, scam,
    set_account_messages_read, set_notice, spawn, verification_code,
};
use crate::model::{FolderRole, Invitation, MailAccount, MailFolder, MailMessage};
use crate::notify::{self, MailAction, MailButtons, Toast};
use crate::{connectors, services, storage};

const CODE_TOASTS: usize = 3;
/// Correos de una tanda en los que se busca una invitacion. Obliga a bajar el cuerpo, asi que con
/// mas a la vez (volver tras un rato apagado) se avisa sin mirar.
const INVITATION_LOOKUPS: usize = 3;

/// Avisa del correo nuevo. Los que traen un codigo de verificacion o una invitacion salen aparte,
/// con sus botones.
pub(super) fn announce_mail(account: &MailAccount, arrived: Vec<MailMessage>) {
    if arrived.is_empty() {
        return;
    }
    let account = account.clone();
    // Aparte: bajar un cuerpo grande no debe retrasar la sincronizacion.
    spawn("announce-mail", move || announce(&account, &arrived));
}

fn announce(account: &MailAccount, arrived: &[MailMessage]) {
    let mut codes = 0;
    let mut rest = Vec::new();
    for message in arrived {
        let code = if codes < CODE_TOASTS && crate::codes::mentions_code(message) {
            verification_code(account, message)
        } else {
            None
        };
        if let Some(code) = code {
            codes += 1;
            notify::show(notify::code_toast(message, code));
        } else if message.category != "other" {
            rest.push(message);
        }
    }
    if rest.len() <= INVITATION_LOOKUPS {
        rest.retain(|message| match invitation_in(account, message) {
            Some(invitation) => {
                notify::show(invitation_toast(&account.id, message, &invitation));
                false
            }
            None => true,
        });
    }
    let name = if account.alias.trim().is_empty() { &account.email } else { &account.alias };
    if let Some(mut toast) = notify::mail_toast(name, &rest) {
        if let [message] = rest.as_slice() {
            toast.mail = Some(read(|state| mail_buttons(state, &account.id, &message.id)));
        }
        notify::show(toast);
    }
}

/// La invitacion del correo, solo si se puede contestar con un clic: ni anulada, ni contestada, ni
/// de un remitente con la menor sospecha.
fn invitation_in(account: &MailAccount, message: &MailMessage) -> Option<Invitation> {
    if message.bulk || message.list_unsubscribe {
        return None;
    }
    let cached = storage::mail_db::load_body(&account.id, &message.id).ok().flatten();
    let body = match cached.filter(|body| !body.may_hide_invitation()) {
        Some(body) => body,
        None => match connectors::fetch_body(account, message) {
            Ok(body) => {
                cache_body(&account.id, &message.id, &body);
                body
            }
            Err(error) => {
                storage::log_fault("invitacion-aviso", &error);
                return None;
            }
        },
    };
    let invitation = body.invitation.clone().filter(|invitation| invitation.response.is_empty())?;
    let refused = read(|state| {
        let message = state.find_message(&account.id, &message.id)?;
        Some(state.invitation_refusal(account, message, &invitation).is_some())
    });
    (refused == Some(false) && !scam::is_suspicious(message, &body)).then_some(invitation)
}

fn invitation_toast(account_id: &str, message: &MailMessage, invitation: &Invitation) -> Toast {
    let mut toast = notify::mail_toast("", &[message]).unwrap_or_default();
    let mut when = crate::event_views::invitation_when(invitation);
    if let Some(place) = invitation.location.lines().map(str::trim).find(|line| !line.is_empty()) {
        when = format!("{when} · {place}");
    }
    toast.lines = vec![format!("Invitación: {}", invitation.title), when];
    toast.mail = Some(MailButtons {
        account_id: account_id.to_string(),
        message_id: message.id.clone(),
        actions: MailAction::ANSWERS.to_vec(),
    });
    toast
}

fn archive_folder(state: &AppState, account_id: &str) -> Option<MailFolder> {
    services::folder_with_role(&state.mail.get(account_id)?.folders, FolderRole::Archive).cloned()
}

fn mail_buttons(state: &AppState, account_id: &str, message_id: &str) -> MailButtons {
    let mut actions = Vec::new();
    if archive_folder(state, account_id).is_some() {
        actions.push(MailAction::Archive);
    }
    actions.push(MailAction::Read);
    MailButtons { account_id: account_id.to_string(), message_id: message_id.to_string(), actions }
}

/// Se ha pulsado un boton del aviso. Llega desde un hilo de Windows.
pub fn press(account_id: &str, message_id: &str, action: MailAction) {
    let (account_id, message_id) = (account_id.to_string(), message_id.to_string());
    spawn("toast-action", move || run(&account_id, &message_id, action));
}

fn run(account_id: &str, message_id: &str, action: MailAction) {
    let folder = read(|state| state.find_message(account_id, message_id).map(|message| message.display_folder().to_string()));
    let (Some(account), Some(folder)) = (account_by_id(account_id), folder) else {
        // Ya se movio o se borro desde otro sitio.
        set_notice(Severity::Info, "El correo de ese aviso ya no está en la bandeja de entrada.");
        return;
    };
    match action {
        MailAction::Read => set_account_messages_read(account_id, vec![message_id.to_string()], true),
        MailAction::Archive => match read(|state| archive_folder(state, account_id)) {
            Some(target) if target.id != folder => move_in_account(account, vec![message_id.to_string()], target, "archivado(s)"),
            _ => {}
        },
        MailAction::Answer(response) => {
            load_body(account_id, message_id);
            if !event_edit::answer_from_toast(account_id, message_id, response) {
                notify::show(answer_toast(false, "Abre el correo en Pulse Mail para contestar a la invitación."));
            }
        }
    }
}

/// Lo que falla al contestar desde un aviso se dice con otro: la ventana puede no estar a la vista.
pub(super) fn answer_toast(answered: bool, text: &str) -> Toast {
    Toast {
        title: if answered { "Invitación contestada" } else { "Invitación sin contestar" }.to_string(),
        lines: vec![text.to_string()],
        tag: "respuesta-invitacion".to_string(),
        group: "correo",
        sound: "ms-winsoundevent:Notification.Default",
        ..Toast::default()
    }
}

/// Trae a memoria el cuerpo guardado al avisar.
fn load_body(account_id: &str, message_id: &str) {
    let key = body_key(account_id, message_id);
    if read(|state| matches!(state.bodies.get(&key), Some(BodyState::Loaded(_)))) {
        return;
    }
    let Some(body) = storage::mail_db::load_body(account_id, message_id).ok().flatten() else { return };
    let check = mutate(|state| {
        state.make_room_for_body();
        state.bodies.insert(key, BodyState::Loaded(Arc::new(body)));
        scam::prepare(state, account_id, message_id)
    });
    if check {
        scam::start(account_id, message_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::AccountMail;

    /// Lo que hace cada boton, con los datos y el CalDAV de `write_demo_data` en `FLUENT_MAIL_DATA_DIR`:
    /// `cargo test -- --ignored toast_buttons`. No muestra avisos.
    #[test]
    #[ignore]
    fn toast_buttons_change_the_mail() {
        assert!(std::env::var_os("FLUENT_MAIL_DATA_DIR").is_some(), "Falta FLUENT_MAIL_DATA_DIR");
        let settings = storage::load_user_settings();
        let account = settings.accounts.iter().find(|account| account.id == "demo").expect("cuenta").clone();
        let cache = storage::load_mail_cache("demo");
        let messages = cache.messages.clone();
        mutate(|state| {
            state.settings = settings;
            state.offline = true;
            state.mail.insert("demo".into(), AccountMail { folders: cache.folders, messages: cache.messages, ..AccountMail::default() });
        });
        let wait = |what: &str, done: &dyn Fn(&AppState) -> bool| {
            let ok = (0..160).any(|_| {
                std::thread::sleep(std::time::Duration::from_millis(250));
                read(|state| done(state))
            });
            assert!(ok, "no se ha visto: {what}; {:?}", read(|state| state.notice.clone().map(|notice| notice.text)));
            println!("ok: {what}");
        };
        let invited = messages.iter().find(|message| message.subject.contains("(5)")).expect("invitación").clone();
        let key = body_key("demo", &invited.id);
        assert!(invitation_in(&account, &invited).is_some());
        press("demo", &invited.id, MailAction::Answer(crate::model::EventResponse::Tentative));
        wait("invitación contestada", &|state| {
            matches!(state.bodies.get(&key), Some(BodyState::Loaded(body)) if body.invitation.as_ref().is_some_and(|found| found.response == "tentativelyAccepted"))
        });
        assert!(invitation_in(&account, &invited).is_none(), "ya contestada");
        let mut others = messages.iter().filter(|message| message.unread && message.category != "other" && message.folder_id != "Archive");
        let archived = others.next().expect("correo").clone();
        press("demo", &archived.id, MailAction::Archive);
        wait("correo archivado", &|state| {
            state.find_message("demo", &archived.id).is_none_or(|message| message.display_folder() != archived.folder_id)
        });
        let seen = others.next().expect("correo").clone();
        press("demo", &seen.id, MailAction::Read);
        wait("correo leído", &|state| state.find_message("demo", &seen.id).is_some_and(|message| !message.unread));
    }

    #[test]
    fn archive_is_offered_only_with_an_archive_folder() {
        let mut state = AppState::default();
        state.mail.insert("a".into(), AccountMail::default());
        assert_eq!(mail_buttons(&state, "a", "m").actions, [MailAction::Read]);
        state.mail.get_mut("a").unwrap().folders =
            vec![MailFolder { id: "arc".into(), role: FolderRole::Archive, ..MailFolder::default() }];
        assert_eq!(mail_buttons(&state, "a", "m").actions, [MailAction::Archive, MailAction::Read]);
    }

    #[test]
    fn an_invitation_toast_says_what_and_where_and_can_be_answered() {
        let message = MailMessage { id: "m".into(), sender: "Eva <eva@example.com>".into(), ..MailMessage::default() };
        let invitation = Invitation {
            title: "Comida <equipo>".into(),
            location: "\n Bar \nPlanta 2".into(),
            recurring: true,
            start_epoch: Some(1_790_000_000),
            end_epoch: Some(1_790_003_600),
            ..Invitation::default()
        };
        let toast = invitation_toast("a", &message, &invitation);
        assert_eq!(toast.title, "Eva");
        assert_eq!(toast.lines[0], "Invitación: Comida <equipo>");
        assert!(toast.lines[1].ends_with("se repite · Bar"), "{}", toast.lines[1]);
        let xml = notify::toast_xml(&toast, true);
        assert!(roxmltree::Document::parse(&xml).is_ok());
        for label in ["Aceptar", "Quizá", "Rechazar"] {
            assert!(xml.contains(&format!("content=\"{label}\"")), "{xml}");
        }
    }
}
