use crate::intelligence::smart_inbox::interest::Interest;
use crate::model::{MailMessage, SwipeAction, recipient_address};
use crate::store::{self, AppState};
use crate::context_menu::{self, Entry};
use crate::{native, popout};

#[derive(Clone, Debug, PartialEq)]
enum Action {
    Interest(Option<Interest>),
    Reply(&'static str),
    OpenWindow,
    CopySender,
    FindSender,
    AutoArchive,
    Block,
    Rule,
    Spam(bool),
    Snooze,
    Mail(SwipeAction),
    Move(String),
}

/// Iconos de Segoe Fluent Icons de cada opcion.
mod glyph {
    pub const INTERESTING: &str = "\u{E734}";
    pub const NOT_INTERESTING: &str = "\u{E8D9}";
    pub const CLEAR: &str = "\u{E894}";
    pub const REPLY: &str = "\u{E8CA}";
    pub const REPLY_ALL: &str = "\u{E8C2}";
    pub const FORWARD: &str = "\u{E89C}";
    pub const READ: &str = "\u{E8C3}";
    pub const UNREAD: &str = "\u{E715}";
    pub const FLAG: &str = "\u{E7C1}";
    pub const SNOOZE: &str = "\u{E823}";
    pub const WINDOW: &str = "\u{E8A7}";
    pub const PERSON: &str = "\u{E77B}";
    pub const SEARCH: &str = "\u{E721}";
    pub const COPY: &str = "\u{E8C8}";
    pub const AUTO_ARCHIVE: &str = "\u{E81C}";
    pub const RULE: &str = "\u{E71C}";
    pub const BLOCK: &str = "\u{E8F8}";
    pub const MOVE: &str = "\u{E8DE}";
    pub const FOLDER: &str = "\u{E8B7}";
    pub const ARCHIVE: &str = "\u{E7B8}";
    pub const DELETE: &str = "\u{E74D}";
}

/// Anade una opcion: `menu.item(...)` pide `&mut menu` y no puede ir dentro de otra llamada a `menu`.
macro_rules! push {
    ($menu:ident, $entry:expr $(,)?) => {{
        let entry = $entry;
        $menu.entries.push(entry);
    }};
}

#[derive(Clone, PartialEq)]
pub struct RowMenu {
    account: String,
    message: String,
    entries: Vec<Entry>,
    actions: Vec<(String, Action)>,
}

impl RowMenu {
    pub fn new(state: &AppState, account_id: &str, message: &MailMessage) -> Option<Self> {
        let account = state
            .settings
            .accounts
            .iter()
            .find(|account| account.id == account_id)?;
        let folders = &state.mail.get(account_id)?.folders;
        let mut menu = Self {
            account: account_id.to_string(),
            message: message.id.clone(),
            entries: Vec::new(),
            actions: Vec::new(),
        };
        let smart = state.settings.smart_inbox.enabled;
        let manual = state.manual_interest(account, message);
        if smart {
            push!(menu, 
                menu.item("Marcar como interesante", glyph::INTERESTING, Action::Interest(Some(Interest::Interesting)),
                    manual != Some(Interest::Interesting)).tint(context_menu::ORANGE),
            );
            push!(menu, menu.item("Marcar como no interesante", glyph::NOT_INTERESTING, Action::Interest(Some(Interest::Other)),
                manual != Some(Interest::Other)));
            if manual.is_some() {
                push!(menu, menu.item("Quitar marca de interés", glyph::CLEAR, Action::Interest(None), true));
            }
            menu.entries.push(Entry::Separator);
        }
        push!(menu, menu.item("Responder", glyph::REPLY, Action::Reply("reply"), true).tint(context_menu::PURPLE).shortcut("Ctrl+R"));
        push!(menu, menu.item("Responder a todos", glyph::REPLY_ALL, Action::Reply("reply_all"), true)
            .tint(context_menu::PURPLE).shortcut("Ctrl+Mayús+R"));
        push!(menu, menu.item("Reenviar", glyph::FORWARD, Action::Reply("forward"), true).tint(context_menu::BLUE).shortcut("Ctrl+F"));
        menu.entries.push(Entry::Separator);
        push!(menu, if message.unread {
            menu.item("Marcar como leído", glyph::READ, Action::Mail(SwipeAction::ToggleRead), true).shortcut("Ctrl+Q")
        } else {
            menu.item("Marcar como no leído", glyph::UNREAD, Action::Mail(SwipeAction::ToggleRead), true).shortcut("Ctrl+U")
        });
        push!(menu, 
            menu.item(if message.flagged { "Quitar marca" } else { "Marcar para seguimiento" }, glyph::FLAG,
                Action::Mail(SwipeAction::Flag), message.pending_folder_id.is_none())
                .tint(context_menu::RED)
                .shortcut("Insert"),
        );
        let now = store::later::local_now();
        let snoozed = state.later.is_snoozed(account_id, &message.id, store::later::now_epoch());
        if !snoozed && message.pending_folder_id.is_none() {
            let options = store::later::snooze_options(now)
                .into_iter()
                .map(|(label, _)| menu.item(label, glyph::SNOOZE, Action::Snooze, true))
                .collect();
            menu.entries.push(Entry::sub("Posponer", glyph::SNOOZE, options));
        }
        push!(menu, menu.item("Abrir en otra ventana", glyph::WINDOW, Action::OpenWindow, true));

        let sender = recipient_address(&message.sender);
        if sender.contains('@') {
            let mut items = vec![
                menu.item("Buscar correos del remitente", glyph::SEARCH, Action::FindSender, true),
                menu.item("Copiar dirección del remitente", glyph::COPY, Action::CopySender, true),
            ];
            let own = sender.eq_ignore_ascii_case(account.from_address());
            if smart && !own {
                items.push(menu.item("Autoarchivar próximos correos…", glyph::AUTO_ARCHIVE, Action::AutoArchive, true));
            }
            if !own {
                items.push(Entry::Separator);
                items.push(menu.item("Crear una regla…", glyph::RULE, Action::Rule, true));
                items.push(menu.item("Bloquear remitente", glyph::BLOCK, Action::Block, true).tint(context_menu::RED));
            }
            menu.entries.push(Entry::sub("Remitente", glyph::PERSON, items));
        }

        if state.settings.smart_inbox.spam_filter {
            let junk = folders.iter().find(|folder| folder.role == crate::model::FolderRole::Junk);
            match junk {
                Some(junk) if junk.id == message.display_folder() => {
                    push!(menu, menu.item("No es correo no deseado", glyph::BLOCK, Action::Spam(false), true));
                }
                Some(_) => push!(menu, menu.item("Es correo no deseado", glyph::BLOCK, Action::Spam(true), true)),
                None => {}
            }
        }

        menu.entries.push(Entry::Separator);
        let destinations = folders
            .iter()
            .filter(|folder| folder.id != message.display_folder())
            .map(|folder| {
                let name = if folders.iter().filter(|other| other.name == folder.name).count() > 1 {
                    format!("A {} ({})", folder.name, folder.id)
                } else {
                    format!("A {}", folder.name)
                };
                menu.item(name, glyph::FOLDER, Action::Move(folder.id.clone()), true)
            })
            .collect::<Vec<_>>();
        if !destinations.is_empty() {
            menu.entries.push(Entry::sub("Mover a", glyph::MOVE, destinations));
        }
        if folders.iter().any(|folder| {
            folder.role == crate::model::FolderRole::Archive && folder.id != message.display_folder()
        }) {
            push!(menu, menu.item("Archivar", glyph::ARCHIVE, Action::Mail(SwipeAction::Archive), true).tint(context_menu::GREEN));
        }
        push!(menu, menu.item("Eliminar", glyph::DELETE, Action::Mail(SwipeAction::Delete), true).shortcut("Supr"));
        Some(menu)
    }

    /// La opcion y, si se puede pulsar, lo que hace.
    fn item(&mut self, label: impl Into<String>, glyph: &'static str, action: Action, enabled: bool) -> Entry {
        let label = label.into();
        if enabled {
            self.actions.push((label.clone(), action));
        }
        Entry::item(label, glyph).enabled(enabled)
    }

    fn execute(&self, label: &str) {
        let Some((_, action)) = self.actions.iter().find(|(text, _)| text == label) else {
            return;
        };
        match action {
            Action::Interest(value) => {
                store::interest::mark_message(&self.account, &self.message, *value)
            }
            Action::Reply(kind) => store::reply_from_window(&self.account, &self.message, kind),
            Action::OpenWindow => popout::open_message_window(&self.account, &self.message),
            Action::CopySender | Action::FindSender => {
                let address = store::message_sender_address(&self.account, &self.message);
                if let Some(address) = address.filter(|address| address.contains('@')) {
                    if *action == Action::FindSender {
                        if store::select_from_window(&self.account, &self.message) {
                            store::search_person(address);
                        }
                    } else {
                        store::copy_person_address(address);
                    }
                }
            }
            Action::AutoArchive => {
                if store::select_from_window(&self.account, &self.message) {
                    store::interest::request_archive_rule();
                }
            }
            Action::Block => store::rules::block_sender(&self.account, &self.message),
            Action::Spam(true) => store::spam::is_spam(&self.account, &self.message),
            Action::Spam(false) => store::spam::not_spam(&self.account, &self.message),
            Action::Rule => store::rules::rule_from_message(&self.account, &self.message),
            Action::Snooze => {
                if store::select_from_window(&self.account, &self.message) {
                    store::later::snooze(vec![self.message.clone()], label);
                }
            }
            Action::Mail(action) => store::swipe_message(&self.account, &self.message, *action),
            Action::Move(folder) => store::move_row(&self.account, &self.message, folder.clone()),
        }
    }

    pub fn open(&self) {
        let anchor = native::menu_anchor(Some((&self.account, &self.message)));
        let menu = self.clone();
        context_menu::show(self.entries.clone(), anchor, move |label| menu.execute(&label));
    }
}
