mod connectors;
mod model;
mod perf;
mod sample_data;
mod services;
mod storage;

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use model::{
    AccountProvider, AppPage, CalendarEvent, Draft, MailAccount, MailFolder, MailMessage,
    Signature, UiState, UserSettings,
};
use sample_data::PAGE_SIZE;
use services::LocalSyncStatusService;
use windows_reactor::*;

fn main() -> Result<()> {
    perf::mark_process_start();

    App::new()
        .title("Fluent Mail")
        .backdrop(Backdrop::Mica)
        .render(app)
}

fn app(cx: &mut RenderCx) -> Element {
    let (page, set_page) = cx.use_state(AppPage::Mail);

    let content: Element = match page {
        AppPage::Mail => component(mail_page, ()),
        AppPage::Calendar => component(calendar_page, ()),
        AppPage::Contacts => component(
            placeholder_page,
            ("Contactos", "La base esta preparada para Graph Contacts."),
        ),
        AppPage::Tasks => component(
            placeholder_page,
            ("Pendientes", "Lista sencilla de tareas y seguimientos."),
        ),
        AppPage::Accounts => component(accounts_page, ()),
        AppPage::Signatures => component(signatures_page, ()),
        AppPage::Settings => component(settings_page, ()),
    };

    NavigationView::new(
        [
            NavViewItem::new("Correo")
                .tag("mail")
                .icon(SymbolGlyph::Mail),
            NavViewItem::new("Calendario")
                .tag("calendar")
                .icon(SymbolGlyph::Flag),
            NavViewItem::new("Contactos")
                .tag("contacts")
                .icon(SymbolGlyph::People),
            NavViewItem::new("Pendientes")
                .tag("tasks")
                .icon(SymbolGlyph::Accept),
            NavViewItem::new("Cuentas")
                .tag("accounts")
                .icon(SymbolGlyph::People),
            NavViewItem::new("Firmas")
                .tag("signatures")
                .icon(SymbolGlyph::Edit),
            NavViewItem::new("Configuracion")
                .tag("settings")
                .icon(SymbolGlyph::Setting),
        ],
        content,
    )
    .selected_tag(page.tag())
    .on_selection_changed(move |tag: String| set_page.call(AppPage::from_tag(&tag)))
    .pane_display_mode(NavViewPaneDisplayMode::Left)
    // Sin pane_title: el nombre de la app ya aparece en la barra de título de la ventana
    .settings_visible(false)
    .pane_toggle_button_visible(true)   // Hamburguer para ocultar/mostrar el panel izquierdo
    .back_button_visible(false)
    .into()
}

fn mail_page(_: &(), cx: &mut RenderCx) -> Element {
    let user_settings = cx.use_memo((), storage::load_user_settings);
    let display_accounts = if user_settings.accounts.is_empty() {
        mock_accounts()
    } else {
        user_settings.accounts.clone()
    };
    let configured_account = user_settings.accounts.first().cloned();
    let account_cache_key = configured_account
        .as_ref()
        .map(|account| account.id.clone())
        .unwrap_or_default();
    let initial_account_secrets = cx.use_memo(account_cache_key.clone(), {
        let account_cache_key = account_cache_key.clone();
        move || {
            if account_cache_key.is_empty() {
                storage::AccountSecrets::default()
            } else {
                storage::load_account_secrets(&account_cache_key).unwrap_or_default()
            }
        }
    });
    let initial_cached_messages = cx.use_memo(account_cache_key.clone(), {
        let account_cache_key = account_cache_key.clone();
        move || {
            if account_cache_key.is_empty() {
                Vec::new()
            } else {
                storage::load_mail_cache(&account_cache_key)
            }
        }
    });
    let saved_draft = cx.use_memo((), storage::load_draft);
    let default_signature = default_signature_body(&user_settings);
    let (visible_count, set_visible_count) = cx.use_state(PAGE_SIZE);
    let (selected_index, set_selected_index) = cx.use_state(0_i32);
    let (query, set_query) = cx.use_state(String::new());
    let (selected_folder, set_selected_folder) = cx.use_state("Bandeja de entrada".to_string());
    let (status_message, set_status_message) = cx.use_state(String::new());
    let default_account_id = display_accounts
        .first()
        .map(|account| account.id.clone())
        .unwrap_or_default();
    let (selected_account_id, set_selected_account_id) = cx.use_state(default_account_id);
    let (expanded_account_ids, set_expanded_account_ids) = cx.use_state(
        display_accounts
            .iter()
            .map(|account| account.id.clone())
            .collect::<Vec<_>>(),
    );
    let (selection_mode, set_selection_mode) = cx.use_state(false);
    let (selected_message_ids, set_selected_message_ids) = cx.use_state(Vec::<String>::new());
    let (focused_filter, set_focused_filter) = cx.use_state("focused".to_string());
    let (mail_dialog, set_mail_dialog) = cx.use_state(String::new());
    let (account_password, set_account_password) =
        cx.use_state(initial_account_secrets.imap_smtp_password.clone());
    let (microsoft_device_code, set_microsoft_device_code) = cx.use_state(String::new());
    let (microsoft_access_token, set_microsoft_access_token) = cx.use_state(String::new());
    let (live_messages, set_live_messages) = cx.use_state(initial_cached_messages);
    let (is_composing, set_is_composing) = cx.use_state(false);
    let (confirm_discard, set_confirm_discard) = cx.use_state(false);
    let (draft_to, set_draft_to) = cx.use_state(saved_draft.to.clone());
    let (draft_cc, set_draft_cc) = cx.use_state(saved_draft.cc.clone());
    let (draft_bcc, set_draft_bcc) = cx.use_state(saved_draft.bcc.clone());
    let (draft_subject, set_draft_subject) = cx.use_state(saved_draft.subject.clone());
    let (draft_body, set_draft_body) = cx.use_state(saved_draft.body.clone());

    let active_account = display_accounts
        .iter()
        .find(|account| account.id == selected_account_id)
        .cloned()
        .or_else(|| display_accounts.first().cloned());
    let source_messages = if live_messages.is_empty() {
        mock_mail_messages()
    } else {
        live_messages.clone()
    };
    let folder_supports_focus = selected_folder == "Bandeja de entrada";
    let visible_source_messages = if folder_supports_focus {
        source_messages
            .iter()
            .filter(|message| {
                let category = if message.category.trim().is_empty() {
                    "focused"
                } else {
                    message.category.as_str()
                };
                category == focused_filter
            })
            .cloned()
            .collect::<Vec<_>>()
    } else {
        source_messages.clone()
    };
    let message_key = services::message_collection_key(&visible_source_messages);
    let snapshot = cx.use_memo(
        (
            message_key.clone(),
            selected_folder.clone(),
            query.clone(),
            visible_count,
            selected_index,
        ),
        || {
            services::page_from_messages(
                &visible_source_messages,
                &selected_folder,
                &query,
                visible_count,
                selected_index,
            )
        },
    );
    let folder_key = services::message_collection_key(&source_messages);
    let active_folders = cx.use_memo(folder_key, || folders_for_shell(&source_messages));
    let draft = Draft {
        to: draft_to.clone(),
        cc: draft_cc.clone(),
        bcc: draft_bcc.clone(),
        subject: draft_subject.clone(),
        body: draft_body.clone(),
    };

    let next_count = (visible_count + PAGE_SIZE).min(snapshot.total_matches);
    let load_more = {
        let set_visible_count = set_visible_count.clone();
        move || set_visible_count.call(next_count)
    };
    let set_query_for_search = set_query.clone();
    let reset_and_search = {
        let set_visible_count = set_visible_count.clone();
        let set_selected_index = set_selected_index.clone();
        let set_status_message = set_status_message.clone();
        move |text: String| {
            set_visible_count.call(PAGE_SIZE);
            set_selected_index.call(0);
            set_status_message.call(String::new());
            set_query_for_search.call(text);
        }
    };
    let select_folder = {
        let set_selected_folder = set_selected_folder.clone();
        let set_visible_count = set_visible_count.clone();
        let set_selected_index = set_selected_index.clone();
        let set_status_message = set_status_message.clone();
        let set_selected_message_ids = set_selected_message_ids.clone();
        let set_focused_filter = set_focused_filter.clone();
        move |folder: String| {
            let is_inbox = folder == "Bandeja de entrada";
            set_selected_folder.call(folder);
            set_visible_count.call(PAGE_SIZE);
            set_selected_index.call(0);
            set_selected_message_ids.call(Vec::new());
            if is_inbox {
                set_focused_filter.call("focused".to_string());
            }
            set_status_message.call(String::new());
            set_query.call(String::new()); // Clear search when switching folders
        }
    };
    let open_compose = {
        let set_is_composing = set_is_composing.clone();
        let set_status_message = set_status_message.clone();
        let set_draft_body = set_draft_body.clone();
        let draft_body = draft_body.clone();
        let default_signature = default_signature.clone();
        move || {
            set_status_message.call(String::new());
            if draft_body.trim().is_empty() && !default_signature.trim().is_empty() {
                let body = format!("\n\n{default_signature}");
                storage::save_draft_deferred(Draft {
                    body: body.clone(),
                    ..Draft::default()
                });
                set_draft_body.call(body);
            }
            set_is_composing.call(true);
        }
    };
    let request_discard = {
        let draft = draft.clone();
        let set_confirm_discard = set_confirm_discard.clone();
        let set_is_composing = set_is_composing.clone();
        move || {
            if draft.is_dirty() {
                set_confirm_discard.call(true);
            } else {
                set_is_composing.call(false);
            }
        }
    };
    let send_draft = {
        let draft = draft.clone();
        let configured_account = configured_account.clone();
        let account_password = account_password.clone();
        let set_is_composing = set_is_composing.clone();
        let set_draft_to = set_draft_to.clone();
        let set_draft_cc = set_draft_cc.clone();
        let set_draft_bcc = set_draft_bcc.clone();
        let set_draft_subject = set_draft_subject.clone();
        let set_draft_body = set_draft_body.clone();
        let set_status_message = set_status_message.clone();
        move || {
            let send_result = configured_account
                .as_ref()
                .filter(|account| matches!(account.provider, AccountProvider::ImapSmtp))
                .filter(|account| !account.smtp_host.trim().is_empty())
                .filter(|_| !account_password.trim().is_empty())
                .map(|account| connectors::send_smtp_message(account, &account_password, &draft));

            match send_result {
                Some(Err(ref error)) => {
                    // SMTP error — keep compose open so the user can retry
                    set_status_message.call(format!("No se pudo enviar por SMTP: {error}"));
                }
                Some(Ok(_)) => {
                    // Sent — clear compose and close
                    set_draft_to.call(String::new());
                    set_draft_cc.call(String::new());
                    set_draft_bcc.call(String::new());
                    set_draft_subject.call(String::new());
                    set_draft_body.call(String::new());
                    let _ = storage::delete_draft();
                    set_status_message.call("Mensaje enviado por SMTP.".to_string());
                    set_is_composing.call(false);
                }
                None => {
                    // No SMTP configured or wrong provider — keep compose intact
                    set_status_message.call(
                        "Configura SMTP y escribe la contrasena de sesion para enviar.".to_string(),
                    );
                }
            }
        }
    };
    let close_discard_dialog = {
        let set_confirm_discard = set_confirm_discard.clone();
        let set_is_composing = set_is_composing.clone();
        let set_draft_to = set_draft_to.clone();
        let set_draft_cc = set_draft_cc.clone();
        let set_draft_bcc = set_draft_bcc.clone();
        let set_draft_subject = set_draft_subject.clone();
        let set_draft_body = set_draft_body.clone();
        move |result: ContentDialogResult| {
            if matches!(result, ContentDialogResult::Primary) {
                set_draft_to.call(String::new());
                set_draft_cc.call(String::new());
                set_draft_bcc.call(String::new());
                set_draft_subject.call(String::new());
                set_draft_body.call(String::new());
                let _ = storage::delete_draft();
                set_is_composing.call(false);
            }

            set_confirm_discard.call(false);
        }
    };
    let right_panel = if is_composing {
        compose_panel(
            draft.clone(),
            {
                let draft = draft.clone();
                move |value| {
                    let next = Draft {
                        to: value.clone(),
                        ..draft.clone()
                    };
                    storage::save_draft_deferred(next);
                    set_draft_to.call(value);
                }
            },
            {
                let draft = draft.clone();
                move |value| {
                    let next = Draft {
                        cc: value.clone(),
                        ..draft.clone()
                    };
                    storage::save_draft_deferred(next);
                    set_draft_cc.call(value);
                }
            },
            {
                let draft = draft.clone();
                move |value| {
                    let next = Draft {
                        bcc: value.clone(),
                        ..draft.clone()
                    };
                    storage::save_draft_deferred(next);
                    set_draft_bcc.call(value);
                }
            },
            {
                let draft = draft.clone();
                move |value| {
                    let next = Draft {
                        subject: value.clone(),
                        ..draft.clone()
                    };
                    storage::save_draft_deferred(next);
                    set_draft_subject.call(value);
                }
            },
            {
                let draft = draft.clone();
                move |value| {
                    let next = Draft {
                        body: value.clone(),
                        ..draft.clone()
                    };
                    storage::save_draft_deferred(next);
                    set_draft_body.call(value);
                }
            },
            request_discard,
            send_draft,
            confirm_discard,
            close_discard_dialog,
        )
    } else {
        let reply = start_reply(
            snapshot.selected_message.clone(),
            {
                let set_draft_to = set_draft_to.clone();
                move |value| set_draft_to.call(value)
            },
            {
                let set_draft_subject = set_draft_subject.clone();
                move |value| set_draft_subject.call(value)
            },
            {
                let set_draft_body = set_draft_body.clone();
                let default_signature = default_signature.clone();
                move |value| set_draft_body.call(with_signature(value, &default_signature))
            },
            {
                let set_is_composing = set_is_composing.clone();
                move |value| set_is_composing.call(value)
            },
            {
                let set_status_message = set_status_message.clone();
                move |value| set_status_message.call(value)
            },
        );
        let forward = start_forward(
            snapshot.selected_message.clone(),
            {
                let set_draft_subject = set_draft_subject.clone();
                move |value| set_draft_subject.call(value)
            },
            {
                let set_draft_body = set_draft_body.clone();
                let default_signature = default_signature.clone();
                move |value| set_draft_body.call(with_signature(value, &default_signature))
            },
            {
                let set_is_composing = set_is_composing.clone();
                move |value| set_is_composing.call(value)
            },
            {
                let set_status_message = set_status_message.clone();
                move |value| set_status_message.call(value)
            },
        );
        let reply_all = reader_action(
            snapshot.selected_message.clone(),
            {
                let set_status_message = set_status_message.clone();
                move |value| set_status_message.call(value)
            },
            "preparado para responder a todos",
        );
        let archive = reader_action(
            snapshot.selected_message.clone(),
            {
                let set_status_message = set_status_message.clone();
                move |value| set_status_message.call(value)
            },
            "archivado",
        );
        let delete = reader_action(
            snapshot.selected_message.clone(),
            {
                let set_status_message = set_status_message.clone();
                move |value| set_status_message.call(value)
            },
            "eliminado",
        );

        reading_pane(
            snapshot.selected_message.clone(),
            reply,
            reply_all,
            forward,
            archive,
            delete,
        )
    };

    let close_mail_dialog = {
        let set_mail_dialog = set_mail_dialog.clone();
        move |_| set_mail_dialog.call(String::new())
    };
    let shell_dialog: Element = if mail_dialog.is_empty() {
        Element::Empty
    } else {
        let (title, content) = match mail_dialog.as_str() {
            "accounts" => (
                "Gestionar cuentas",
                "Vista mock para anadir, quitar o modificar cuentas. La pantalla Cuentas conserva la configuracion real.",
            ),
            "settings" => (
                "Configuracion",
                "Vista mock de ajustes generales: apariencia, notificaciones, firmas y sincronizacion.",
            ),
            _ => ("Correo", "Accion preparada."),
        };
        ContentDialog::new(title)
            .content(content)
            .close_button_text("Cerrar")
            .is_open(true)
            .on_closed(close_mail_dialog)
            .into()
    };

    let refresh_list = {
        let selected_folder = selected_folder.clone();
        let set_status_message = set_status_message.clone();
        move || {
            set_status_message.call(format!(
                "Carpeta '{}' actualizada con datos de la sesion.",
                selected_folder
            ));
        }
    };
    let select_mode_action = {
        let selection_mode = selection_mode;
        let set_selection_mode = set_selection_mode.clone();
        let set_selected_message_ids = set_selected_message_ids.clone();
        let set_status_message = set_status_message.clone();
        move || {
            let next = !selection_mode;
            set_selection_mode.call(next);
            set_selected_message_ids.call(Vec::new());
            set_status_message.call(if next {
                "Modo de seleccion multiple activado.".to_string()
            } else {
                "Modo de seleccion desactivado.".to_string()
            });
        }
    };
    let archive_selected = selected_ids_action(
        selected_message_ids.clone(),
        set_selected_message_ids.clone(),
        set_status_message.clone(),
        "archivados",
    );
    let delete_selected = selected_ids_action(
        selected_message_ids.clone(),
        set_selected_message_ids.clone(),
        set_status_message.clone(),
        "borrados",
    );
    let mark_selected = selected_ids_action(
        selected_message_ids.clone(),
        set_selected_message_ids.clone(),
        set_status_message.clone(),
        "marcados como leidos/no leidos",
    );
    let toggle_account = {
        let expanded_account_ids = expanded_account_ids.clone();
        let set_expanded_account_ids = set_expanded_account_ids.clone();
        move |account_id: String| {
            let mut next = expanded_account_ids.clone();
            if next.iter().any(|id| id == &account_id) {
                next.retain(|id| id != &account_id);
            } else {
                next.push(account_id);
            }
            set_expanded_account_ids.call(next);
        }
    };
    let choose_account = {
        let set_selected_account_id = set_selected_account_id.clone();
        let set_selected_index = set_selected_index.clone();
        let set_selected_message_ids = set_selected_message_ids.clone();
        let set_status_message = set_status_message.clone();
        move |account_id: String| {
            set_selected_account_id.call(account_id);
            set_selected_index.call(0);
            set_selected_message_ids.call(Vec::new());
            set_status_message.call("Cuenta activa cambiada.".to_string());
        }
    };
    let on_message = {
        let selection_mode = selection_mode;
        let selected_message_ids = selected_message_ids.clone();
        let set_selected_message_ids = set_selected_message_ids.clone();
        let set_selected_index = set_selected_index.clone();
        let set_status_message = set_status_message.clone();
        move |(index, id): (i32, String)| {
            if selection_mode {
                let mut next = selected_message_ids.clone();
                if next.iter().any(|item| item == &id) {
                    next.retain(|item| item != &id);
                } else {
                    next.push(id);
                }
                set_selected_message_ids.call(next);
            } else {
                set_selected_index.call(index);
                set_selected_message_ids.call(Vec::new());
                set_status_message.call(String::new());
            }
        }
    };

    grid((
        accounts_sidebar(
            display_accounts,
            active_account,
            active_folders,
            selected_account_id,
            expanded_account_ids,
            selected_folder.clone(),
            open_compose,
            choose_account,
            toggle_account,
            select_folder,
            {
                let set_mail_dialog = set_mail_dialog.clone();
                move || set_mail_dialog.call("accounts".to_string())
            },
            {
                let set_mail_dialog = set_mail_dialog.clone();
                move || set_mail_dialog.call("settings".to_string())
            },
        ),
        mail_list_pane(
            selected_folder.clone(),
            query.clone(),
            snapshot.visible_count,
            snapshot.total_matches,
            snapshot.query_elapsed_micros,
            snapshot.state,
            status_message.clone(),
            snapshot.messages.clone(),
            selected_index,
            selection_mode,
            selected_message_ids.clone(),
            snapshot.has_more,
            folder_supports_focus,
            focused_filter.clone(),
            reset_and_search,
            refresh_list,
            select_mode_action,
            archive_selected,
            delete_selected,
            mark_selected,
            move |filter| set_focused_filter.call(filter),
            on_message,
            load_more,
        )
        .grid_column(1),
        right_panel.grid_column(2),
        shell_dialog.grid_column_span(3),
    ))
    .columns([
        GridLength::Pixel(280.0),
        GridLength::Pixel(420.0),
        GridLength::Star(1.0),
    ])
    .column_spacing(0.0)
    .into()
}

#[allow(clippy::too_many_arguments)]
fn accounts_sidebar<FCompose, FAccount, FToggle, FFolder, FManage, FSettings>(
    accounts: Vec<MailAccount>,
    _active_account: Option<MailAccount>,
    folders: Vec<MailFolder>,
    selected_account_id: String,
    expanded_account_ids: Vec<String>,
    selected_folder: String,
    on_compose: FCompose,
    on_account: FAccount,
    on_toggle: FToggle,
    on_folder: FFolder,
    on_manage: FManage,
    on_settings: FSettings,
) -> Element
where
    FCompose: Fn() + 'static,
    FAccount: Fn(String) + Clone + 'static,
    FToggle: Fn(String) + Clone + 'static,
    FFolder: Fn(String) + Clone + 'static,
    FManage: Fn() + 'static,
    FSettings: Fn() + 'static,
{
    let account_sections = accounts
        .iter()
        .map(|account| {
            account_section(
                account.clone(),
                folders.clone(),
                account.id == selected_account_id,
                expanded_account_ids.iter().any(|id| id == &account.id),
                selected_folder.clone(),
                on_account.clone(),
                on_toggle.clone(),
                on_folder.clone(),
            )
        })
        .collect::<Vec<_>>();

    grid((
        button("Nuevo correo")
            .icon(SymbolGlyph::Edit)
            .accent()
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .margin(Thickness::uniform(12.0))
            .on_click(on_compose),
        scroll_viewer(vstack(account_sections).spacing(6.0).padding(Thickness::xy(12.0, 0.0)))
            .grid_row(1),
        sidebar_bottom_actions(on_manage, on_settings).grid_row(2),
    ))
    .rows([
        GridLength::Auto,
        GridLength::Star(1.0),
        GridLength::Auto,
    ])
    .background(ThemeRef::LayerFill)
    .into()
}

#[allow(clippy::too_many_arguments)]
fn account_section<FAccount, FToggle, FFolder>(
    account: MailAccount,
    folders: Vec<MailFolder>,
    is_active: bool,
    is_expanded: bool,
    selected_folder: String,
    on_account: FAccount,
    on_toggle: FToggle,
    on_folder: FFolder,
) -> Element
where
    FAccount: Fn(String) + Clone + 'static,
    FToggle: Fn(String) + Clone + 'static,
    FFolder: Fn(String) + Clone + 'static,
{
    let account_id_for_select = account.id.clone();
    let account_id_for_toggle = account.id.clone();
    let display = if account.display_name.trim().is_empty() {
        account_label(&account)
    } else {
        account.display_name.clone()
    };
    let subtitle = if account.email.trim().is_empty() {
        provider_label(account.provider).to_string()
    } else {
        account.email.clone()
    };
    let chevron = if is_expanded { "v" } else { ">" };
    let header = border(
        grid((
            hstack((
                PersonPicture::new()
                    .initials(initials_for_account(&account))
                    .width(34.0)
                    .height(34.0),
                vstack((
                    text_block(display).font_size(13.0).semibold(),
                    text_block(subtitle)
                        .font_size(11.0)
                        .foreground(ThemeRef::SecondaryText),
                ))
                .spacing(1.0),
            ))
            .spacing(10.0),
            button(chevron)
                .subtle()
                .width(36.0)
                .tooltip("Expandir o colapsar carpetas")
                .on_click(move || on_toggle(account_id_for_toggle.clone()))
                .grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Auto])
        .column_spacing(6.0),
    )
    .padding(Thickness::xy(8.0, 8.0))
    .corner_radius(8.0)
    .background(if is_active {
        ThemeRef::AccentSecondary
    } else {
        ThemeRef::CardBackground
    })
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .on_tapped(move || on_account(account_id_for_select.clone()));

    let tree = if is_expanded {
        folder_tree(folders, selected_folder, on_folder)
            .margin(Thickness::xy(0.0, 4.0))
            .into()
    } else {
        Element::Empty
    };

    vstack((header, tree)).spacing(2.0).into()
}

fn folder_tree<FFolder>(folders: Vec<MailFolder>, selected_folder: String, on_folder: FFolder) -> Element
where
    FFolder: Fn(String) + Clone + 'static,
{
    vstack(
        folders
            .iter()
            .map(|folder| {
                let folder_name = folder.name.clone();
                let on_folder = on_folder.clone();
                let is_selected = folder.name == selected_folder;
                let unread: Element = if folder.unread > 0 {
                    InfoBadge::numeric(folder.unread as i32)
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(1)
                        .into()
                } else {
                    Element::Empty
                };

                border(
                    grid((
                        button(folder.name.clone())
                            .icon(folder_icon_glyph(&folder.name))
                            .subtle()
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .tooltip(format!("Abrir {}", folder.name))
                            .on_click(move || on_folder(folder_name.clone())),
                        unread,
                    ))
                    .columns([GridLength::Star(1.0), GridLength::Auto]),
                )
                .corner_radius(6.0)
                .background(if is_selected {
                    ThemeRef::AccentSecondary
                } else {
                    ThemeRef::CardBackground
                })
                .into()
            })
            .collect::<Vec<Element>>(),
    )
    .spacing(2.0)
    .into()
}

fn sidebar_bottom_actions<FManage, FSettings>(on_manage: FManage, on_settings: FSettings) -> Element
where
    FManage: Fn() + 'static,
    FSettings: Fn() + 'static,
{
    vstack((
        border(Element::Empty)
            .height(1.0)
            .background(ThemeRef::DividerStroke),
        button("Gestionar cuentas")
            .icon(SymbolGlyph::People)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .on_click(on_manage),
        button("Configuracion")
            .icon(SymbolGlyph::Setting)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .on_click(on_settings),
    ))
    .spacing(6.0)
    .padding(Thickness::uniform(12.0))
    .into()
}

#[allow(clippy::too_many_arguments)]
fn mail_list_pane<FSearch, FRefresh, FSelectMode, FArchive, FDelete, FMark, FFilter, FMessage, FMore>(
    folder: String,
    query: String,
    visible: usize,
    total: usize,
    query_elapsed_micros: u128,
    state: UiState,
    status_message: String,
    messages: Vec<MailMessage>,
    selected_index: i32,
    selection_mode: bool,
    selected_ids: Vec<String>,
    has_more: bool,
    show_focus_filter: bool,
    focused_filter: String,
    on_search: FSearch,
    on_refresh: FRefresh,
    on_select_mode: FSelectMode,
    on_archive: FArchive,
    on_delete: FDelete,
    on_mark: FMark,
    on_filter: FFilter,
    on_message: FMessage,
    on_more: FMore,
) -> Element
where
    FSearch: Fn(String) + 'static,
    FRefresh: Fn() + 'static,
    FSelectMode: Fn() + 'static,
    FArchive: Fn() + 'static,
    FDelete: Fn() + 'static,
    FMark: Fn() + 'static,
    FFilter: Fn(String) + Clone + 'static,
    FMessage: Fn((i32, String)) + Clone + 'static,
    FMore: Fn() + 'static,
{
    grid((
        vstack((
            mail_list_header(&folder, visible, total, query_elapsed_micros),
            mail_search_bar(query, on_search),
            mail_command_bar(
                selection_mode,
                !selected_ids.is_empty(),
                on_refresh,
                on_select_mode,
                on_archive,
                on_delete,
                on_mark,
            ),
            focused_other_filter(show_focus_filter, focused_filter, on_filter),
            state_banner(state, query_elapsed_micros),
            transient_status(&status_message),
        ))
        .spacing(8.0)
        .padding(Thickness::uniform(12.0)),
        mail_list(
            messages,
            selected_index,
            selected_ids,
            selection_mode,
            on_message,
        )
        .grid_row(1),
        button(if has_more {
            format!("Cargar {PAGE_SIZE} mas")
        } else {
            "Todo cargado".to_string()
        })
        .enabled(has_more)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .margin(Thickness::uniform(12.0))
        .on_click(on_more)
        .grid_row(2),
    ))
    .rows([
        GridLength::Auto,
        GridLength::Star(1.0),
        GridLength::Auto,
    ])
    .background(ThemeRef::CardBackground)
    .into()
}

fn mail_search_bar<FSearch>(query: String, on_search: FSearch) -> Element
where
    FSearch: Fn(String) + 'static,
{
    auto_suggest_box(query)
        .placeholder("Buscar correo")
        .on_text_changed(on_search)
        .into()
}

#[allow(clippy::too_many_arguments)]
fn mail_command_bar<FRefresh, FSelect, FArchive, FDelete, FMark>(
    selection_mode: bool,
    has_selection: bool,
    on_refresh: FRefresh,
    on_select: FSelect,
    on_archive: FArchive,
    on_delete: FDelete,
    on_mark: FMark,
) -> Element
where
    FRefresh: Fn() + 'static,
    FSelect: Fn() + 'static,
    FArchive: Fn() + 'static,
    FDelete: Fn() + 'static,
    FMark: Fn() + 'static,
{
    hstack((
        button("Actualizar")
            .icon(SymbolGlyph::Sync)
            .tooltip("Actualizar carpeta")
            .on_click(on_refresh),
        button(if selection_mode { "Cancelar seleccion" } else { "Seleccionar" })
            .icon(SymbolGlyph::Accept)
            .tooltip("Seleccionar correos")
            .on_click(on_select),
        button("Archivar")
            .icon(SymbolGlyph::Save)
            .tooltip("Archivar seleccion")
            .enabled(has_selection)
            .on_click(on_archive),
        button("Borrar")
            .icon(SymbolGlyph::Delete)
            .tooltip("Borrar seleccion")
            .enabled(has_selection)
            .on_click(on_delete),
        button("Leido/no leido")
            .icon(SymbolGlyph::Mail)
            .tooltip("Marcar como leido o no leido")
            .enabled(has_selection)
            .on_click(on_mark),
    ))
    .spacing(6.0)
    .into()
}

fn focused_other_filter<FFilter>(
    enabled: bool,
    focused_filter: String,
    on_filter: FFilter,
) -> Element
where
    FFilter: Fn(String) + Clone + 'static,
{
    if !enabled {
        return Element::Empty;
    }

    let on_other = on_filter.clone();
    hstack((
        button("Importante")
            .enabled(focused_filter != "focused")
            .on_click(move || on_filter("focused".to_string())),
        button("Otros")
            .enabled(focused_filter != "other")
            .on_click(move || on_other("other".to_string())),
    ))
    .spacing(6.0)
    .into()
}

fn mail_list<FMessage>(
    messages: Vec<MailMessage>,
    selected_index: i32,
    selected_ids: Vec<String>,
    selection_mode: bool,
    on_message: FMessage,
) -> Element
where
    FMessage: Fn((i32, String)) + Clone + 'static,
{
    if messages.is_empty() {
        return empty_state(
            "Sin correos",
            "No hay mensajes para la cuenta, carpeta o filtro seleccionado.",
        )
        .margin(Thickness::uniform(12.0))
        .into();
    }

    scroll_viewer(
        vstack(
            messages
                .iter()
                .enumerate()
                .map(|(index, message)| {
                    let on_message = on_message.clone();
                    let id = message.id.clone();
                    let is_checked = selected_ids.iter().any(|item| item == &message.id);
                    mail_list_item_shell(
                        message,
                        index as i32 == selected_index,
                        is_checked,
                        selection_mode,
                        move || on_message((index as i32, id.clone())),
                    )
                })
                .collect::<Vec<Element>>(),
        )
        .spacing(2.0)
        .padding(Thickness::xy(10.0, 0.0)),
    )
    .into()
}

fn mail_list_item_shell(
    message: &MailMessage,
    is_selected: bool,
    is_checked: bool,
    selection_mode: bool,
    on_select: impl Fn() + 'static,
) -> Element {
    let sender_name = sender_display_name(&message.sender);
    let date_label = mail_short_date(&message.date);
    let unread_dot: Element = if message.unread {
        border(Element::Empty)
            .width(8.0)
            .height(8.0)
            .corner_radius(4.0)
            .background(ThemeRef::Accent)
            .vertical_alignment(VerticalAlignment::Center)
            .into()
    } else {
        border(Element::Empty).width(8.0).height(8.0).into()
    };
    let selected_mark = if selection_mode {
        if is_checked { "[x] " } else { "[ ] " }
    } else {
        ""
    };
    let flags = format!(
        "{}{}",
        if message.has_attachments { " adj" } else { "" },
        if message.category == "focused" { " !" } else { "" }
    );

    border(
        hstack((
            unread_dot,
            vstack((
                grid((
                    text_block(format!("{selected_mark}{sender_name}"))
                        .font_size(13.0)
                        .semibold(),
                    text_block(date_label)
                        .font_size(11.0)
                        .foreground(ThemeRef::TertiaryText)
                        .horizontal_alignment(HorizontalAlignment::Right)
                        .grid_column(1),
                ))
                .columns([GridLength::Star(1.0), GridLength::Auto]),
                text_block(message.subject.clone())
                    .font_size(13.0)
                    .foreground(if message.unread {
                        ThemeRef::Accent
                    } else {
                        ThemeRef::PrimaryText
                    })
                    .wrap(),
                text_block(format!("{}{}", message.preview, flags))
                    .font_size(12.0)
                    .foreground(ThemeRef::SecondaryText)
                    .wrap(),
            ))
            .spacing(3.0),
        ))
        .spacing(8.0),
    )
    .padding(Thickness::xy(10.0, 10.0))
    .corner_radius(8.0)
    .background(if is_selected || is_checked {
        ThemeRef::AccentSecondary
    } else {
        ThemeRef::CardBackground
    })
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .on_tapped(on_select)
    .into()
}

fn selected_ids_action(
    selected_ids: Vec<String>,
    set_selected_message_ids: windows_reactor::SetState<Vec<String>>,
    set_status: windows_reactor::SetState<String>,
    action: &'static str,
) -> impl Fn() + 'static {
    move || {
        let count = selected_ids.len();
        if count > 0 {
            set_status.call(format!("{count} correo(s) {action} en esta sesion."));
            set_selected_message_ids.call(Vec::new());
        }
    }
}

fn mock_accounts() -> Vec<MailAccount> {
    vec![
        MailAccount {
            id: "mock-work".to_string(),
            display_name: "Trabajo".to_string(),
            email: "ana@fastmail.local".to_string(),
            provider: AccountProvider::ImapSmtp,
            username: "ana@fastmail.local".to_string(),
            ..MailAccount::default()
        },
        MailAccount {
            id: "mock-personal".to_string(),
            display_name: "Personal".to_string(),
            email: "ana.personal@example.com".to_string(),
            provider: AccountProvider::Microsoft365,
            ..MailAccount::default()
        },
    ]
}

fn mock_mail_messages() -> Vec<MailMessage> {
    vec![
        mock_message(
            "mock-1",
            "Bandeja de entrada",
            "Claudia Torres <claudia@contoso.com>",
            "Revision final del contrato",
            "He dejado marcados los dos puntos pendientes para cerrar hoy.",
            "2026-06-02T09:18:00Z",
            true,
            true,
            "focused",
        ),
        mock_message(
            "mock-2",
            "Bandeja de entrada",
            "Equipo Producto <producto@contoso.com>",
            "Notas de lanzamiento 2.4",
            "La build candidata ya esta lista y necesita validacion visual.",
            "2026-06-02T08:42:00Z",
            true,
            false,
            "focused",
        ),
        mock_message(
            "mock-3",
            "Bandeja de entrada",
            "Newsletter Windows <news@microsoft.com>",
            "Novedades de Fluent Design",
            "Resumen semanal con patrones de interfaz y accesibilidad.",
            "2026-06-01T17:20:00Z",
            false,
            false,
            "other",
        ),
        mock_message(
            "mock-4",
            "Enviados",
            "Soporte FastMail <support@fastmail.local>",
            "Re: Configuracion SMTP",
            "Gracias, adjunto capturas de la configuracion actual.",
            "2026-06-01T12:06:00Z",
            false,
            true,
            "other",
        ),
        mock_message(
            "mock-5",
            "Borradores",
            "Marta Ruiz <marta@example.com>",
            "Propuesta de calendario",
            "Pendiente completar disponibilidad antes de enviar.",
            "2026-05-31T19:10:00Z",
            false,
            false,
            "focused",
        ),
        mock_message(
            "mock-6",
            "Archivados",
            "Legal <legal@contoso.com>",
            "Politica de retencion",
            "Documento archivado para consulta posterior.",
            "2026-05-30T15:44:00Z",
            false,
            true,
            "other",
        ),
        mock_message(
            "mock-7",
            "Spam",
            "Premios <promo@example.net>",
            "Has sido seleccionado",
            "Mensaje clasificado automaticamente como spam.",
            "2026-05-29T10:00:00Z",
            true,
            false,
            "other",
        ),
    ]
}

#[allow(clippy::too_many_arguments)]
fn mock_message(
    id: &str,
    folder: &str,
    sender: &str,
    subject: &str,
    preview: &str,
    date: &str,
    unread: bool,
    has_attachments: bool,
    category: &str,
) -> MailMessage {
    MailMessage {
        id: id.to_string(),
        sender: sender.to_string(),
        subject: subject.to_string(),
        preview: preview.to_string(),
        date: date.to_string(),
        folder: folder.to_string(),
        unread,
        has_attachments,
        category: category.to_string(),
        search_index: format!("{sender} {subject} {preview}").to_lowercase(),
    }
}

fn folders_for_shell(messages: &[MailMessage]) -> Vec<MailFolder> {
    let base = [
        "Bandeja de entrada",
        "Enviados",
        "Borradores",
        "Archivados",
        "Papelera",
        "Spam",
        "Clientes",
        "Finanzas",
    ];

    base.iter()
        .map(|name| MailFolder {
            name: (*name).to_string(),
            unread: messages
                .iter()
                .filter(|message| message.unread && effective_message_folder(message) == *name)
                .count() as u32,
        })
        .collect()
}

fn effective_message_folder(message: &MailMessage) -> &str {
    if message.folder.trim().is_empty() {
        "Bandeja de entrada"
    } else {
        message.folder.as_str()
    }
}

fn reading_pane<FReply, FReplyAll, FForward, FArchive, FDelete>(
    message: Option<MailMessage>,
    on_reply: FReply,
    on_reply_all: FReplyAll,
    on_forward: FForward,
    on_archive: FArchive,
    on_delete: FDelete,
) -> Element
where
    FReply: Fn() + 'static,
    FReplyAll: Fn() + 'static,
    FForward: Fn() + 'static,
    FArchive: Fn() + 'static,
    FDelete: Fn() + 'static,
{
    let Some(message) = message else {
        return mail_empty_state().into();
    };

    grid((
        mail_header(
            message.clone(),
            on_reply,
            on_reply_all,
            on_forward,
            on_archive,
            on_delete,
        ),
        mail_body(message).grid_row(1),
    ))
    .rows([GridLength::Auto, GridLength::Star(1.0)])
    .background(ThemeRef::LayerFill)
    .into()
}

fn mail_header<FReply, FReplyAll, FForward, FArchive, FDelete>(
    message: MailMessage,
    on_reply: FReply,
    on_reply_all: FReplyAll,
    on_forward: FForward,
    on_archive: FArchive,
    on_delete: FDelete,
) -> Element
where
    FReply: Fn() + 'static,
    FReplyAll: Fn() + 'static,
    FForward: Fn() + 'static,
    FArchive: Fn() + 'static,
    FDelete: Fn() + 'static,
{
    grid((
        hstack((
            PersonPicture::new()
                .initials(initials_from_text(&sender_display_name(&message.sender)))
                .width(42.0)
                .height(42.0),
            vstack((
                text_block(sender_display_name(&message.sender))
                    .font_size(16.0)
                    .semibold(),
                text_block("Para: ana@fastmail.local")
                    .font_size(12.0)
                    .foreground(ThemeRef::SecondaryText),
                text_block(message.subject.clone())
                    .font_size(20.0)
                    .semibold()
                    .wrap(),
            ))
            .spacing(3.0),
        ))
        .spacing(12.0),
        hstack((
            button("Responder")
                .icon(SymbolGlyph::Back)
                .tooltip("Responder")
                .on_click(on_reply),
            button("Responder a todos")
                .icon(SymbolGlyph::Mail)
                .tooltip("Responder a todos")
                .on_click(on_reply_all),
            button("Reenviar")
                .icon(SymbolGlyph::Forward)
                .tooltip("Reenviar")
                .on_click(on_forward),
            button("Archivar")
                .icon(SymbolGlyph::Save)
                .tooltip("Archivar")
                .on_click(on_archive),
            button("Eliminar")
                .icon(SymbolGlyph::Delete)
                .tooltip("Eliminar")
                .on_click(on_delete),
        ))
        .spacing(6.0)
        .horizontal_alignment(HorizontalAlignment::Right)
        .grid_column(1),
    ))
    .columns([GridLength::Star(1.0), GridLength::Auto])
    .column_spacing(12.0)
    .padding(Thickness::uniform(18.0))
    .background(ThemeRef::CardBackground)
    .into()
}

fn mail_body(message: MailMessage) -> Element {
    scroll_viewer(
        vstack((
            text_block(message.date)
                .font_size(12.0)
                .foreground(ThemeRef::TertiaryText),
            text_block(message.preview)
                .font_size(15.0)
                .wrap(),
            text_block("Este panel esta preparado para renderizar HTML basico de correo.")
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText)
                .wrap(),
            attachment_strip(message.has_attachments),
        ))
        .spacing(16.0)
        .padding(Thickness::uniform(24.0)),
    )
    .into()
}

fn mail_empty_state() -> Border {
    empty_state(
        "Selecciona un correo para leerlo",
        "La vista de lectura mostrara aqui remitente, destinatarios, asunto, cuerpo y adjuntos.",
    )
    .margin(Thickness::uniform(24.0))
}


#[allow(clippy::too_many_arguments)]
fn folder_pane<FCompose, FFolder, FPassword, FSync, FM365Start, FM365Check>(
    folders: Vec<MailFolder>,
    selected_folder: &str,
    cached_messages: usize,
    account: Option<MailAccount>,
    account_password: String,
    on_compose: FCompose,
    on_folder: FFolder,
    on_password: FPassword,
    on_sync: FSync,
    on_m365_start: FM365Start,
    on_m365_check: FM365Check,
) -> Element
where
    FCompose: Fn() + 'static,
    FFolder: Fn(String) + Clone + 'static,
    FPassword: Fn(String) + 'static,
    FSync: Fn() + 'static,
    FM365Start: Fn() + 'static,
    FM365Check: Fn() + 'static,
{
    // === Cabecera de cuenta (esquina superior, estilo Wino Mail) ===
    let account_header: Element = match account.as_ref() {
        Some(acc) => {
            let display = if !acc.display_name.trim().is_empty() {
                acc.display_name.clone()
            } else if !acc.email.trim().is_empty() {
                acc.email.clone()
            } else {
                acc.username.clone()
            };
            let subtitle = if !acc.email.trim().is_empty() {
                acc.email.clone()
            } else {
                provider_label(acc.provider).to_string()
            };
            hstack((
                PersonPicture::new()
                    .initials(initials_for_account(acc))
                    .width(36.0)
                    .height(36.0),
                vstack((
                    text_block(display).font_size(13.0).semibold(),
                    text_block(subtitle)
                        .font_size(11.0)
                        .foreground(ThemeRef::SecondaryText),
                ))
                .spacing(1.0),
            ))
            .spacing(10.0)
            .margin(Thickness::xy(2.0, 4.0))
            .into()
        }
        None => text_block("Sin cuenta")
            .font_size(13.0)
            .foreground(ThemeRef::SecondaryText)
            .margin(Thickness::xy(2.0, 4.0))
            .into(),
    };

    // === Pie del panel: solo sincronizar (credenciales via Cuentas, no aqui) ===
    let auth_section: Element = match account {
        Some(acc) => {
            // Boton de sincronizar (usa contrasena guardada/en sesion; si no hay, falla con status)
            let sync_btn: Element = if matches!(acc.provider, AccountProvider::ImapSmtp) {
                button("Sincronizar bandeja")
                    .icon(SymbolGlyph::Sync)
                    .accent()
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .on_click(on_sync)
                    .into()
            } else {
                hstack((
                    button("Iniciar M365")
                        .icon(SymbolGlyph::World)
                        .accent()
                        .on_click(on_m365_start),
                    button("Login OK")
                        .icon(SymbolGlyph::Accept)
                        .on_click(on_m365_check),
                    button("Sync")
                        .icon(SymbolGlyph::Sync)
                        .on_click(on_sync),
                ))
                .spacing(4.0)
                .into()
            };
            vstack((
                border(Element::Empty)
                    .height(1.0)
                    .background(ThemeRef::DividerStroke),
                sync_btn,
                text_block(format!("{cached_messages} mensajes en sesion"))
                    .font_size(11.0)
                    .foreground(ThemeRef::TertiaryText),
            ))
            .spacing(6.0)
            .into()
        }
        None => text_block("Sin cuenta — ve a Cuentas")
            .font_size(11.0)
            .foreground(ThemeRef::SecondaryText)
            .into(),
    };
    // Consumir los callbacks no usados para que Rust no se queje
    let _ = account_password;
    let _ = on_password;

    vstack((
        // Cuenta en la parte superior (prominente, Wino Mail)
        account_header,
        // Boton nuevo correo — ancho completo, acento
        button("Nuevo correo")
            .icon(SymbolGlyph::Edit)
            .accent()
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .on_click(on_compose),
        // Divisor
        border(Element::Empty)
            .height(1.0)
            .background(ThemeRef::DividerStroke),
        // Etiqueta de seccion de buzones
        text_block("BUZONES")
            .font_size(11.0)
            .semibold()
            .foreground(ThemeRef::TertiaryText)
            .margin(Thickness::xy(4.0, 2.0)),
        // Lista de carpetas
        folder_list(folders, selected_folder, on_folder),
        // Auth / sync al pie
        auth_section,
    ))
    .spacing(8.0)
    .padding(Thickness::uniform(12.0))
    .into()
}

#[allow(dead_code)]
fn section_label(text: &str) -> Element {
    text_block(text.to_uppercase())
        .font_size(11.0)
        .semibold()
        .foreground(ThemeRef::TertiaryText)
        .margin(Thickness::xy(4.0, 6.0))
        .into()
}

fn mail_list_header(
    folder: &str,
    visible: usize,
    total: usize,
    _query_elapsed_micros: u128,
) -> Element {
    grid((
        vstack((
            text_block(folder.to_string())
                .font_size(20.0)
                .semibold(),
            text_block(mail_count_label(visible, total))
                .font_size(12.0)
                .foreground(ThemeRef::TertiaryText),
        ))
        .spacing(2.0),
        button("Filtrar")
            .icon(SymbolGlyph::Flag)
            .subtle()
            .horizontal_alignment(HorizontalAlignment::Right)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(1),
    ))
    .columns([GridLength::Star(1.0), GridLength::Auto])
    .into()
}

fn initials_for_account(account: &MailAccount) -> String {
    let source = if account.display_name.trim().is_empty() {
        account.email.as_str()
    } else {
        account.display_name.as_str()
    };
    initials_from_text(source)
}

fn initials_from_text(source: &str) -> String {
    let initials = source
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .take(2)
        .filter_map(|part| part.chars().next())
        .collect::<String>()
        .to_uppercase();

    if initials.is_empty() {
        "FM".to_string()
    } else {
        initials
    }
}

fn account_avatar(initials: String, address: String) -> Element {
    let (title, subtitle) = parse_display_address(&address);

    hstack((
        // WinUI PersonPicture — renders initials in a colored circle natively
        PersonPicture::new()
            .initials(initials)
            .width(36.0)
            .height(36.0),
        vstack((
            text_block(title).font_size(13.0).semibold(),
            text_block(subtitle)
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText),
        ))
        .spacing(2.0),
    ))
    .spacing(10.0)
    .into()
}

fn parse_display_address(address: &str) -> (String, String) {
    if let Some(bracket) = address.find(" <") {
        let name = address[..bracket].trim().trim_matches('"').to_string();
        let email = address[bracket + 2..]
            .trim_end_matches('>')
            .trim()
            .to_string();
        if !name.is_empty() {
            return (name, email);
        }
    }
    // No display name — use part before @ as title
    if let Some(at) = address.find('@') {
        return (address[..at].to_string(), address.to_string());
    }
    (address.to_string(), String::new())
}

fn folder_list<FFolder>(
    folders: Vec<MailFolder>,
    selected_folder: &str,
    on_folder: FFolder,
) -> Element
where
    FFolder: Fn(String) + Clone + 'static,
{
    vstack(
        folders
            .iter()
            .map(|folder| {
                let folder_name = folder.name.clone();
                let on_folder = on_folder.clone();
                let is_selected = folder.name == selected_folder;
                let icon = folder_icon_glyph(&folder.name);

                // Badge on the right side with unread count
                let badge: Element = if folder.unread > 0 {
                    InfoBadge::numeric(folder.unread as i32)
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(1)
                        .into()
                } else {
                    Element::Empty
                };

                // Grid: button (Star) | badge (Auto) — like a NavViewItem
                let row = grid((
                    button(folder.name.clone())
                        .icon(icon)
                        .subtle()
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .on_click(move || on_folder(folder_name.clone())),
                    badge,
                ))
                .columns([GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(4.0);

                // Item plano: solo el seleccionado lleva fondo de acento (Wino Mail)
                border(row)
                    .corner_radius(4.0)
                    .padding(Thickness::xy(0.0, 1.0))
                    .background(if is_selected {
                        ThemeRef::AccentSecondary
                    } else {
                        ThemeRef::CardBackground
                    })
                    .margin(Thickness::xy(0.0, 1.0))
                    .into()
            })
            .collect::<Vec<Element>>(),
    )
    .spacing(0.0)
    .into()
}

fn message_list_item(
    message: &MailMessage,
    is_selected: bool,
    on_select: impl Fn() + 'static,
) -> Element {
    let sender_name = sender_display_name(&message.sender);
    let initials = initials_from_text(&sender_name);
    let date_label = mail_short_date(&message.date);

    // Punto de no leido — circulo acento 8 × 8, espaciador transparente si leido
    let unread_dot: Element = if message.unread {
        border(Element::Empty)
            .width(8.0)
            .height(8.0)
            .corner_radius(4.0)
            .background(ThemeRef::Accent)
            .vertical_alignment(VerticalAlignment::Center)
            .into()
    } else {
        border(Element::Empty).width(8.0).height(8.0).into()
    };

    // Fila 1: remitente (Star) | fecha (Auto)
    let sender_row = grid((
        text_block(sender_name)
            .font_size(13.0)
            .semibold()
            .foreground(ThemeRef::PrimaryText),
        text_block(date_label)
            .font_size(11.0)
            .foreground(ThemeRef::TertiaryText)
            .grid_column(1),
    ))
    .columns([GridLength::Star(1.0), GridLength::Auto]);

    // Fila 2: asunto — acento si no leido
    let subject_text = if message.has_attachments {
        format!("📎  {}", message.subject)
    } else {
        message.subject.clone()
    };
    let subject = text_block(subject_text)
        .font_size(13.0)
        .foreground(if message.unread {
            ThemeRef::Accent
        } else {
            ThemeRef::PrimaryText
        });

    // Fila 3: preview
    let preview: Element = if message.preview.is_empty() {
        Element::Empty
    } else {
        text_block(message.preview.clone())
            .font_size(12.0)
            .foreground(ThemeRef::SecondaryText)
            .into()
    };

    // Contenedor con fondo segun seleccion + on_tapped para seleccionar
    border(
        hstack((
            unread_dot,
            PersonPicture::new()
                .initials(initials)
                .width(40.0)
                .height(40.0)
                .vertical_alignment(VerticalAlignment::Top),
            vstack((sender_row, subject, preview)).spacing(2.0),
        ))
        .spacing(10.0),
    )
    .padding(Thickness::xy(8.0, 10.0))
    .corner_radius(4.0)
    .background(if is_selected {
        ThemeRef::AccentSecondary
    } else {
        ThemeRef::CardBackground
    })
    .margin(Thickness::xy(0.0, 1.0))
    .on_tapped(on_select)
    .into()
}

fn mail_list_or_setup<FSelect>(
    account: Option<MailAccount>,
    messages: Vec<MailMessage>,
    selected_index: i32,
    on_select: FSelect,
) -> Element
where
    FSelect: Fn(i32) + Clone + 'static,
{
    if account.is_none() {
        return empty_state(
            "Configura tu cuenta",
            "Abre Cuentas, guarda un servidor IMAP/SMTP y vuelve aqui para cargar correo real.",
        )
        .height(300.0)
        .into();
    }

    if messages.is_empty() {
        return empty_state(
            "Sin correo cargado",
            "Pulsa Sincronizar bandeja para cargar. Si es la primera vez, introduce la contrasena en Cuentas.",
        )
        .height(300.0)
        .into();
    }

    // scroll_viewer + vstack en lugar de virtual_list para evitar problemas de
    // medicion de altura en WinUI 3 ListView con DataTemplate externo.
    let items: Vec<Element> = messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            let is_selected = index as i32 == selected_index;
            let cb = on_select.clone();
            message_list_item(message, is_selected, move || cb(index as i32))
        })
        .collect();

    scroll_viewer(vstack(items).spacing(0.0))
        .height(640.0)
        .into()
}

fn start_reply(
    message: Option<MailMessage>,
    set_to: impl Fn(String) + Clone + 'static,
    set_subject: impl Fn(String) + Clone + 'static,
    set_body: impl Fn(String) + Clone + 'static,
    set_is_composing: impl Fn(bool) + Clone + 'static,
    set_status: impl Fn(String) + Clone + 'static,
) -> impl Fn() + 'static {
    move || {
        if let Some(message) = &message {
            let to = message.sender.clone();
            let subject = format!("RE: {}", message.subject);
            let body = format!("\n\n--- Mensaje original ---\n{}", message.preview);
            storage::save_draft_deferred(Draft {
                to: to.clone(),
                subject: subject.clone(),
                body: body.clone(),
                ..Draft::default()
            });
            set_to(to);
            set_subject(subject);
            set_body(body);
            set_status(String::new());
            set_is_composing(true);
        }
    }
}

fn start_forward(
    message: Option<MailMessage>,
    set_subject: impl Fn(String) + Clone + 'static,
    set_body: impl Fn(String) + Clone + 'static,
    set_is_composing: impl Fn(bool) + Clone + 'static,
    set_status: impl Fn(String) + Clone + 'static,
) -> impl Fn() + 'static {
    move || {
        if let Some(message) = &message {
            let subject = format!("FWD: {}", message.subject);
            let body = format!(
                "\n\n--- Mensaje reenviado ---\nDe: {}\n{}",
                message.sender, message.preview
            );
            storage::save_draft_deferred(Draft {
                subject: subject.clone(),
                body: body.clone(),
                ..Draft::default()
            });
            set_subject(subject);
            set_body(body);
            set_status(String::new());
            set_is_composing(true);
        }
    }
}

fn reader_action(
    message: Option<MailMessage>,
    set_status: impl Fn(String) + Clone + 'static,
    action: &'static str,
) -> impl Fn() + 'static {
    move || {
        if let Some(message) = &message {
            set_status(format!(
                "Correo '{}' marcado como {} en esta sesion.",
                message.subject, action
            ));
        }
    }
}

fn default_signature_body(settings: &UserSettings) -> String {
    settings
        .signatures
        .iter()
        .find(|signature| signature.name == settings.default_signature_name)
        .or_else(|| {
            settings
                .signatures
                .iter()
                .find(|signature| signature.is_default)
        })
        .or_else(|| settings.signatures.first())
        .map(|signature| signature.body.clone())
        .unwrap_or_default()
}

fn with_signature(body: String, signature: &str) -> String {
    if signature.trim().is_empty() || body.contains(signature.trim()) {
        body
    } else {
        format!("{body}\n\n{signature}")
    }
}

fn mail_reader<FReply, FForward, FArchive, FDelete>(
    message: Option<MailMessage>,
    on_reply: FReply,
    on_forward: FForward,
    on_archive: FArchive,
    on_delete: FDelete,
) -> Element
where
    FReply: Fn() + 'static,
    FForward: Fn() + 'static,
    FArchive: Fn() + 'static,
    FDelete: Fn() + 'static,
{
    match message {
        Some(message) => vstack((
            // Barra de acciones completa — estilo Wino Mail (icono + etiqueta derecha)
            command_bar(vec![
                app_bar_button_icon("Responder", SymbolGlyph::Back),
                app_bar_button_icon("Responder a todos", SymbolGlyph::Mail),
                app_bar_button_icon("Reenviar", SymbolGlyph::Forward),
                app_bar_separator(),
                app_bar_button_icon("Archivar", SymbolGlyph::Save),
                app_bar_button_icon("Eliminar", SymbolGlyph::Delete),
                app_bar_separator(),
                app_bar_button_icon("Marcar", SymbolGlyph::Flag),
                app_bar_button_icon("Mas", SymbolGlyph::More),
            ])
            .default_label_position(CommandBarLabelPos::Right)
            .on_click(move |label: String| match label.as_str() {
                "Responder" | "Responder a todos" => on_reply(),
                "Reenviar" => on_forward(),
                "Archivar" => on_archive(),
                "Eliminar" => on_delete(),
                _ => {}
            }),
            // Panel de lectura — scroll libre, tipografia Wino Mail
            scroll_viewer(
                vstack((
                    // Asunto — 24 px semibold (BodyLarge/Title, Wino Mail)
                    text_block(message.subject.clone())
                        .font_size(24.0)
                        .semibold()
                        .wrap(),
                    // Fila remitente: PersonPicture 40 px + nombre/email | fecha derecha
                    grid((
                        hstack((
                            PersonPicture::new()
                                .initials(initials_from_text(&sender_display_name(&message.sender)))
                                .width(40.0)
                                .height(40.0),
                            vstack((
                                text_block(sender_display_name(&message.sender))
                                    .font_size(13.0)
                                    .semibold(),
                                text_block(message.sender.clone())
                                    .font_size(12.0)
                                    .foreground(ThemeRef::TertiaryText),
                            ))
                            .spacing(2.0),
                        ))
                        .spacing(12.0),
                        text_block(message.date.clone())
                            .font_size(12.0)
                            .foreground(ThemeRef::TertiaryText)
                            .horizontal_alignment(HorizontalAlignment::Right)
                            .vertical_alignment(VerticalAlignment::Center)
                            .grid_column(1),
                    ))
                    .columns([GridLength::Star(1.0), GridLength::Auto]),
                    // Divisor entre cabecera y cuerpo
                    border(Element::Empty)
                        .height(1.0)
                        .background(ThemeRef::DividerStroke),
                    // Cuerpo del mensaje
                    text_block(message.preview.clone())
                        .wrap()
                        .font_size(14.0)
                        .foreground(ThemeRef::PrimaryText),
                    attachment_strip(message.has_attachments),
                    quick_reply_strip(&message.sender),
                ))
                .spacing(16.0)
                .padding(Thickness::uniform(20.0)),
            ),
        ))
        .spacing(0.0)
        .padding(Thickness::xy(8.0, 0.0))
        .into(),
        None => empty_state("Elige un mensaje", "Tu correo aparecera aqui.").into(),
    }
}

fn attachment_strip(has_attachments: bool) -> Element {
    if !has_attachments {
        return Element::Empty;
    }

    InfoBar::new("Adjuntos")
        .message("Este mensaje tiene adjuntos. La descarga se realiza bajo demanda al abrir el mensaje completo.")
        .informational()
        .is_closable(false)
        .into()
}

fn quick_reply_strip(sender: &str) -> Element {
    let sender_name = sender_display_name(sender);
    vstack((
        border(Element::Empty)
            .height(1.0)
            .background(ThemeRef::DividerStroke),
        text_block("Respuesta rapida")
            .font_size(13.0)
            .semibold()
            .foreground(ThemeRef::SecondaryText),
        // Chips de respuesta rapida — estilo Wino Mail
        hstack((
            button("Gracias").subtle(),
            button("Lo reviso").subtle(),
            button("En camino").subtle(),
            button("Sin problema").subtle(),
        ))
        .spacing(6.0),
        // Caja de respuesta simulada con PersonPicture nativo
        border(
            hstack((
                PersonPicture::new()
                    .initials("YO")
                    .width(36.0)
                    .height(36.0),
                text_block(format!("Responder a {sender_name}…"))
                    .font_size(13.0)
                    .foreground(ThemeRef::SecondaryText)
                    .vertical_alignment(VerticalAlignment::Center)
                    .wrap(),
            ))
            .spacing(12.0),
        )
        .padding(Thickness::xy(12.0, 10.0))
        .corner_radius(8.0)
        .background(ThemeRef::ControlFill)
        .border_brush(ThemeRef::ControlStroke)
        .border_thickness(Thickness::uniform(1.0)),
    ))
    .spacing(10.0)
    .into()
}

#[allow(clippy::too_many_arguments)]
fn compose_panel<FTo, FCc, FBcc, FSubject, FBody, FDiscard, FSend, FClosed>(
    draft: Draft,
    on_to: FTo,
    on_cc: FCc,
    on_bcc: FBcc,
    on_subject: FSubject,
    on_body: FBody,
    on_discard: FDiscard,
    on_send: FSend,
    confirm_discard: bool,
    on_discard_closed: FClosed,
) -> Element
where
    FTo: Fn(String) + 'static,
    FCc: Fn(String) + 'static,
    FBcc: Fn(String) + 'static,
    FSubject: Fn(String) + 'static,
    FBody: Fn(String) + 'static,
    FDiscard: Fn() + 'static,
    FSend: Fn() + 'static,
    FClosed: Fn(ContentDialogResult) + 'static,
{
    let can_send = draft.can_send();
    let validation = compose_validation(&draft);

    // Ventana de redaccion flotante — estilo Wino Mail (panel derecho completo)
    vstack((
        // Barra de accion superior: Enviar | Adjuntar | — | Descartar
        command_bar(vec![
            app_bar_button_icon("Enviar", SymbolGlyph::Send),
            app_bar_button_icon("Adjuntar", SymbolGlyph::Add),
            app_bar_separator(),
            app_bar_button_icon("Descartar", SymbolGlyph::Delete),
        ])
        .on_click(move |label: String| match label.as_str() {
            "Enviar" => on_send(),
            "Descartar" => on_discard(),
            _ => {}
        }),
        // Tarjeta de redaccion
        border(
            vstack((
                // Cabecera de la ventana
                grid((
                    text_block(if draft.is_dirty() {
                        "Nuevo mensaje — borrador guardado"
                    } else {
                        "Nuevo mensaje"
                    })
                    .font_size(16.0)
                    .semibold(),
                    text_block(if can_send { "" } else { "Completa destinatario y asunto" })
                        .font_size(11.0)
                        .foreground(ThemeRef::SecondaryText)
                        .vertical_alignment(VerticalAlignment::Center)
                        .horizontal_alignment(HorizontalAlignment::Right)
                        .grid_column(1),
                ))
                .columns([GridLength::Star(1.0), GridLength::Auto]),
                // Divisor
                border(Element::Empty)
                    .height(1.0)
                    .background(ThemeRef::DividerStroke),
                // Aviso de validacion (solo si es necesario)
                validation,
                // Campos de destinatarios
                text_box(draft.to)
                    .header("Para")
                    .placeholder("nombre@ejemplo.com")
                    .on_changed(on_to),
                text_box(draft.cc)
                    .header("CC")
                    .placeholder("Opcional")
                    .on_changed(on_cc),
                text_box(draft.bcc)
                    .header("CCO")
                    .placeholder("Opcional")
                    .on_changed(on_bcc),
                // Asunto
                text_box(draft.subject)
                    .header("Asunto")
                    .placeholder("Resumen breve")
                    .on_changed(on_subject),
                // Cuerpo — area rica
                rich_edit_box(draft.body)
                    .placeholder("Escribe aqui…")
                    .on_changed(on_body)
                    .height(300.0),
                // Dialogo de confirmacion de descarte
                ContentDialog::new("Descartar borrador?")
                    .content("Hay cambios sin guardar. Si descartas, se vaciara el borrador local.")
                    .primary_button_text("Descartar")
                    .close_button_text("Seguir editando")
                    .is_open(confirm_discard)
                    .on_closed(on_discard_closed),
            ))
            .spacing(12.0),
        )
        .padding(Thickness::uniform(20.0))
        .corner_radius(8.0)
        .background(ThemeRef::CardBackground)
        .border_brush(ThemeRef::CardStroke)
        .border_thickness(Thickness::uniform(1.0)),
    ))
    .spacing(0.0)
    .padding(Thickness::uniform(16.0))
    .into()
}

fn compose_validation(draft: &Draft) -> Element {
    if !draft.is_dirty() || draft.can_send() {
        return Element::Empty;
    }

    let message = if !draft.to.trim().is_empty() && !draft.recipient_valid() {
        "Revisa el destinatario. Debe parecer una direccion de correo."
    } else if draft.recipient_valid() && !draft.subject_valid() {
        "Anade un asunto para poder enviar."
    } else {
        "Completa al menos el destinatario y el asunto."
    };

    InfoBar::new("Falta informacion")
        .message(message)
        .warning()
        .is_closable(false)
        .into()
}

fn calendar_page(_: &(), cx: &mut RenderCx) -> Element {
    let user_settings = cx.use_memo((), storage::load_user_settings);
    let configured_account = user_settings.accounts.first().cloned();
    let (view, set_view) = cx.use_state("week".to_string());
    let (is_adding_event, set_is_adding_event) = cx.use_state(false);
    let (graph_events, set_graph_events) = cx.use_state(Vec::<CalendarEvent>::new());
    let (local_events, set_local_events) = cx.use_state(Vec::<CalendarEvent>::new());
    let (status, set_status) = cx.use_state(String::new());
    let (event_title, set_event_title) = cx.use_state(String::new());
    let (event_time, set_event_time) = cx.use_state(String::new());
    let (event_location, set_event_location) = cx.use_state(String::new());
    let mut events = graph_events.clone();
    events.extend(local_events.clone());
    let week = services::current_week();
    let load_graph_calendar = {
        let configured_account = configured_account.clone();
        let set_graph_events = set_graph_events.clone();
        let set_status = set_status.clone();
        move || match configured_account.clone() {
            Some(account) if matches!(account.provider, AccountProvider::Microsoft365) => {
                let token = storage::load_account_secrets(&account.id).and_then(|secrets| {
                    connectors::refresh_microsoft_token(&account, &secrets.microsoft_refresh_token)
                });

                match token {
                    Ok(token) => {
                        if account.remember_credentials && !token.refresh_token.trim().is_empty() {
                            let _ = storage::save_microsoft_refresh_token(
                                &account.id,
                                &token.refresh_token,
                            );
                        }

                        match connectors::graph_calendar_events(&token.access_token, 25) {
                            Ok(events) => {
                                let count = events.len();
                                set_graph_events.call(events);
                                set_status.call(format!(
                                    "Calendario Microsoft 365 cargado: {count} evento(s)."
                                ));
                            }
                            Err(error) => {
                                set_status.call(format!("No se pudo leer calendario Graph: {error}"))
                            }
                        }
                    }
                    Err(error) => set_status.call(format!(
                        "No se pudo renovar Microsoft 365. Ve a Cuentas, marca recordar credenciales y completa el login: {error}"
                    )),
                }
            }
            Some(_) => set_status.call(
                "El calendario real requiere una cuenta Microsoft 365 con token guardado."
                    .to_string(),
            ),
            None => set_status.call(
                "Guarda una cuenta Microsoft 365 en Cuentas para cargar calendario real."
                    .to_string(),
            ),
        }
    };
    let open_event_form = {
        let set_is_adding_event = set_is_adding_event.clone();
        move || set_is_adding_event.call(true)
    };
    let cancel_event_form = {
        let set_is_adding_event = set_is_adding_event.clone();
        move || set_is_adding_event.call(false)
    };
    let save_event = {
        let local_events = local_events.clone();
        let title = event_title.clone();
        let time = event_time.clone();
        let location = event_location.clone();
        let set_local_events = set_local_events.clone();
        let set_event_title = set_event_title.clone();
        let set_event_time = set_event_time.clone();
        let set_event_location = set_event_location.clone();
        let set_is_adding_event = set_is_adding_event.clone();
        move || {
            if title.trim().is_empty() || time.trim().is_empty() {
                return;
            }

            let mut next = local_events.clone();
            next.push(CalendarEvent {
                id: format!("local-event-{}", next.len() + 1),
                title: title.trim().to_string(),
                time: time.trim().to_string(),
                location: if location.trim().is_empty() {
                    "Sin ubicacion".to_string()
                } else {
                    location.trim().to_string()
                },
                calendar: "Local".to_string(),
            });

            set_local_events.call(next);
            set_event_title.call(String::new());
            set_event_time.call(String::new());
            set_event_location.call(String::new());
            set_is_adding_event.call(false);
        }
    };
    let event_form = if is_adding_event {
        event_editor(
            event_title.clone(),
            event_time.clone(),
            event_location.clone(),
            move |value| set_event_title.call(value),
            move |value| set_event_time.call(value),
            move |value| set_event_location.call(value),
            save_event,
            cancel_event_form,
        )
    } else {
        Element::Empty
    };

    vstack((
        hstack((
            title("Calendario"),
            button("Dia").enabled(view != "day").on_click({
                let set_view = set_view.clone();
                move || set_view.call("day".to_string())
            }),
            button("Semana").enabled(view != "week").on_click({
                let set_view = set_view.clone();
                move || set_view.call("week".to_string())
            }),
            button("Mes")
                .enabled(view != "month")
                .on_click(move || set_view.call("month".to_string())),
            button("Nuevo evento")
                .icon(SymbolGlyph::Add)
                .accent()
                .on_click(open_event_form),
            button("Cargar Microsoft 365")
                .icon(SymbolGlyph::Sync)
                .on_click(load_graph_calendar),
        ))
        .spacing(8.0),
        transient_status(&status),
        grid((
            calendar_grid(&week, &events),
            agenda(events, event_form).grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Pixel(320.0)])
        .column_spacing(16.0),
    ))
    .spacing(16.0)
    .padding(Thickness::uniform(20.0))
    .background(ThemeRef::SolidBackground)
    .into()
}

fn calendar_grid(week: &[(String, String); 7], events: &[CalendarEvent]) -> Element {
    grid(
        week.iter()
            .enumerate()
            .map(|(index, (label, date_key))| {
                // Match events whose ISO start time begins with the day's date key.
                let day_events = events
                    .iter()
                    .filter(|e| e.time.starts_with(date_key.as_str()))
                    .cloned()
                    .collect::<Vec<_>>();

                calendar_day_cell(label, day_events).grid_column(index as i32)
            })
            .collect::<Vec<Element>>(),
    )
    .columns([
        GridLength::Star(1.0),
        GridLength::Star(1.0),
        GridLength::Star(1.0),
        GridLength::Star(1.0),
        GridLength::Star(1.0),
        GridLength::Star(1.0),
        GridLength::Star(1.0),
    ])
    .column_spacing(8.0)
    .into()
}

fn calendar_day_cell(day: &str, events: Vec<CalendarEvent>) -> Element {
    border(
        vstack((
            text_block(day).semibold(),
            vstack(
                events
                    .iter()
                    .take(2)
                    .map(event_card)
                    .collect::<Vec<Element>>(),
            )
            .spacing(6.0),
        ))
        .spacing(8.0),
    )
    .padding(Thickness::uniform(12.0))
    .min_height(460.0)
    .corner_radius(8.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .into()
}

fn agenda(events: Vec<CalendarEvent>, editor: Element) -> Element {
    border(
        vstack((
            subtitle("Agenda"),
            editor,
            vstack(events.iter().map(event_card).collect::<Vec<Element>>()).spacing(8.0),
        ))
        .spacing(12.0),
    )
    .padding(Thickness::uniform(14.0))
    .corner_radius(8.0)
    .background(ThemeRef::LayerFill)
    .into()
}

#[allow(clippy::too_many_arguments)]
fn event_editor<FTitle, FTime, FLocation, FSave, FCancel>(
    title_value: String,
    time_value: String,
    location_value: String,
    on_title: FTitle,
    on_time: FTime,
    on_location: FLocation,
    on_save: FSave,
    on_cancel: FCancel,
) -> Element
where
    FTitle: Fn(String) + 'static,
    FTime: Fn(String) + 'static,
    FLocation: Fn(String) + 'static,
    FSave: Fn() + 'static,
    FCancel: Fn() + 'static,
{
    let can_save = !title_value.trim().is_empty() && !time_value.trim().is_empty();

    border(
        vstack((
            text_block("Nuevo evento").semibold(),
            event_validation(can_save),
            text_box(title_value)
                .header("Titulo")
                .placeholder("Ej. Comida con Ana")
                .on_changed(on_title),
            text_box(time_value)
                .header("Hora")
                .placeholder("Ej. 13:30 - 14:30")
                .on_changed(on_time),
            text_box(location_value)
                .header("Ubicacion")
                .placeholder("Opcional")
                .on_changed(on_location),
            hstack((
                button("Guardar")
                    .icon(SymbolGlyph::Save)
                    .accent()
                    .enabled(can_save)
                    .on_click(on_save),
                button("Cancelar")
                    .icon(SymbolGlyph::Cancel)
                    .on_click(on_cancel),
            ))
            .spacing(8.0),
        ))
        .spacing(8.0),
    )
    .padding(Thickness::uniform(12.0))
    .corner_radius(8.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .into()
}

fn event_validation(can_save: bool) -> Element {
    if can_save {
        return Element::Empty;
    }

    InfoBar::new("Faltan datos")
        .message("Titulo y hora son obligatorios.")
        .warning()
        .is_closable(false)
        .into()
}

fn event_card(event: &CalendarEvent) -> Element {
    border(
        vstack((
            text_block(event.title.clone()).semibold(),
            text_block(event.time.clone())
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText),
            text_block(event.location.clone())
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText),
        ))
        .spacing(3.0),
    )
    .padding(Thickness::uniform(10.0))
    .corner_radius(8.0)
    .background(ThemeRef::ControlFill)
    .border_brush(ThemeRef::ControlStroke)
    .border_thickness(Thickness::uniform(1.0))
    .into()
}

fn accounts_page(_: &(), cx: &mut RenderCx) -> Element {
    let initial_settings = cx.use_memo((), storage::load_user_settings);
    let saved_accounts = initial_settings.accounts.clone();
    let initial_account = saved_accounts
        .first()
        .cloned()
        .unwrap_or_else(|| new_account_draft(AccountProvider::ImapSmtp));
    let initial_signature = initial_settings
        .signatures
        .first()
        .cloned()
        .unwrap_or_default();
    let (accounts, set_accounts) = cx.use_state(saved_accounts.clone());
    let (selected_account_id, set_selected_account_id) = cx.use_state(initial_account.id.clone());
    let (is_new_account, set_is_new_account) = cx.use_state(saved_accounts.is_empty());
    let (account_provider, set_account_provider) = cx.use_state(match initial_account.provider {
        AccountProvider::Microsoft365 => "m365".to_string(),
        AccountProvider::ImapSmtp => "imap".to_string(),
    });
    let (display_name, set_display_name) = cx.use_state(initial_account.display_name.clone());
    let (email, set_email) = cx.use_state(initial_account.email.clone());
    let (username, set_username) = cx.use_state(initial_account.username.clone());
    let (imap_host, set_imap_host) = cx.use_state(initial_account.imap_host.clone());
    let (imap_port, set_imap_port) = cx.use_state(initial_account.imap_port.to_string());
    let (smtp_host, set_smtp_host) = cx.use_state(initial_account.smtp_host.clone());
    let (smtp_port, set_smtp_port) = cx.use_state(initial_account.smtp_port.to_string());
    let (microsoft_tenant, set_microsoft_tenant) =
        cx.use_state(initial_account.microsoft_tenant.clone());
    let (microsoft_client_id, set_microsoft_client_id) =
        cx.use_state(initial_account.microsoft_client_id.clone());
    let (remember_secret, set_remember_secret) = cx.use_state(
        initial_account.remember_credentials || storage::has_account_secret(&initial_account.id),
    );
    let (session_password, set_session_password) = cx.use_state(String::new());
    let (status, set_status) = cx.use_state(String::new());
    let (microsoft_device_code, set_microsoft_device_code) = cx.use_state(String::new());
    let (microsoft_access_token, set_microsoft_access_token) = cx.use_state(String::new());

    let account = MailAccount {
        id: if selected_account_id.is_empty() {
            format!("account-{}", unix_timestamp_millis())
        } else {
            selected_account_id.clone()
        },
        display_name: display_name.clone(),
        email: email.clone(),
        provider: if account_provider == "m365" {
            AccountProvider::Microsoft365
        } else {
            AccountProvider::ImapSmtp
        },
        remember_credentials: remember_secret,
        imap_host: imap_host.clone(),
        imap_port: parse_port(&imap_port, 993),
        smtp_host: smtp_host.clone(),
        smtp_port: parse_port(&smtp_port, 587),
        username: username.clone(),
        microsoft_tenant: microsoft_tenant.clone(),
        microsoft_client_id: microsoft_client_id.clone(),
    };
    let account_list = account_list_panel(
        accounts.clone(),
        selected_account_id.clone(),
        {
            let set_selected_account_id = set_selected_account_id.clone();
            let set_is_new_account = set_is_new_account.clone();
            let set_account_provider = set_account_provider.clone();
            let set_display_name = set_display_name.clone();
            let set_email = set_email.clone();
            let set_username = set_username.clone();
            let set_imap_host = set_imap_host.clone();
            let set_imap_port = set_imap_port.clone();
            let set_smtp_host = set_smtp_host.clone();
            let set_smtp_port = set_smtp_port.clone();
            let set_microsoft_tenant = set_microsoft_tenant.clone();
            let set_microsoft_client_id = set_microsoft_client_id.clone();
            let set_remember_secret = set_remember_secret.clone();
            let set_session_password = set_session_password.clone();
            move |selected| {
                load_account_form(
                    &selected,
                    &set_selected_account_id,
                    &set_is_new_account,
                    &set_account_provider,
                    &set_display_name,
                    &set_email,
                    &set_username,
                    &set_imap_host,
                    &set_imap_port,
                    &set_smtp_host,
                    &set_smtp_port,
                    &set_microsoft_tenant,
                    &set_microsoft_client_id,
                    &set_remember_secret,
                    &set_session_password,
                    false,
                );
            }
        },
        {
            let set_selected_account_id = set_selected_account_id.clone();
            let set_is_new_account = set_is_new_account.clone();
            let set_account_provider = set_account_provider.clone();
            let set_display_name = set_display_name.clone();
            let set_email = set_email.clone();
            let set_username = set_username.clone();
            let set_imap_host = set_imap_host.clone();
            let set_imap_port = set_imap_port.clone();
            let set_smtp_host = set_smtp_host.clone();
            let set_smtp_port = set_smtp_port.clone();
            let set_microsoft_tenant = set_microsoft_tenant.clone();
            let set_microsoft_client_id = set_microsoft_client_id.clone();
            let set_remember_secret = set_remember_secret.clone();
            let set_session_password = set_session_password.clone();
            move || {
                let selected = new_account_draft(AccountProvider::ImapSmtp);
                load_account_form(
                    &selected,
                    &set_selected_account_id,
                    &set_is_new_account,
                    &set_account_provider,
                    &set_display_name,
                    &set_email,
                    &set_username,
                    &set_imap_host,
                    &set_imap_port,
                    &set_smtp_host,
                    &set_smtp_port,
                    &set_microsoft_tenant,
                    &set_microsoft_client_id,
                    &set_remember_secret,
                    &set_session_password,
                    true,
                );
            }
        },
        {
            let set_selected_account_id = set_selected_account_id.clone();
            let set_is_new_account = set_is_new_account.clone();
            let set_account_provider = set_account_provider.clone();
            let set_display_name = set_display_name.clone();
            let set_email = set_email.clone();
            let set_username = set_username.clone();
            let set_imap_host = set_imap_host.clone();
            let set_imap_port = set_imap_port.clone();
            let set_smtp_host = set_smtp_host.clone();
            let set_smtp_port = set_smtp_port.clone();
            let set_microsoft_tenant = set_microsoft_tenant.clone();
            let set_microsoft_client_id = set_microsoft_client_id.clone();
            let set_remember_secret = set_remember_secret.clone();
            let set_session_password = set_session_password.clone();
            move || {
                let selected = new_account_draft(AccountProvider::Microsoft365);
                load_account_form(
                    &selected,
                    &set_selected_account_id,
                    &set_is_new_account,
                    &set_account_provider,
                    &set_display_name,
                    &set_email,
                    &set_username,
                    &set_imap_host,
                    &set_imap_port,
                    &set_smtp_host,
                    &set_smtp_port,
                    &set_microsoft_tenant,
                    &set_microsoft_client_id,
                    &set_remember_secret,
                    &set_session_password,
                    true,
                );
            }
        },
    );

    scroll_viewer(
        vstack((
            title("Cuentas"),
            InfoBar::new("Puesta en marcha")
                .message("Cada cuenta se guarda como una entrada independiente. Selecciona una para editarla o crea una nueva desde cero.")
                .informational()
                .is_closable(false),
            account_list,
            account_settings_panel(
                account.clone(),
                account_provider.clone(),
                session_password.clone(),
                remember_secret,
                {
                    let set_selected_account_id = set_selected_account_id.clone();
                    let set_is_new_account = set_is_new_account.clone();
                    let set_account_provider = set_account_provider.clone();
                    let set_display_name = set_display_name.clone();
                    let set_email = set_email.clone();
                    let set_username = set_username.clone();
                    let set_imap_host = set_imap_host.clone();
                    let set_imap_port = set_imap_port.clone();
                    let set_smtp_host = set_smtp_host.clone();
                    let set_smtp_port = set_smtp_port.clone();
                    let set_microsoft_tenant = set_microsoft_tenant.clone();
                    let set_microsoft_client_id = set_microsoft_client_id.clone();
                    let set_remember_secret = set_remember_secret.clone();
                    let set_session_password = set_session_password.clone();
                    move || {
                        let selected = new_account_draft(AccountProvider::ImapSmtp);
                        load_account_form(
                            &selected,
                            &set_selected_account_id,
                            &set_is_new_account,
                            &set_account_provider,
                            &set_display_name,
                            &set_email,
                            &set_username,
                            &set_imap_host,
                            &set_imap_port,
                            &set_smtp_host,
                            &set_smtp_port,
                            &set_microsoft_tenant,
                            &set_microsoft_client_id,
                            &set_remember_secret,
                            &set_session_password,
                            true,
                        );
                    }
                },
                {
                    let set_selected_account_id = set_selected_account_id.clone();
                    let set_is_new_account = set_is_new_account.clone();
                    let set_account_provider = set_account_provider.clone();
                    let set_display_name = set_display_name.clone();
                    let set_email = set_email.clone();
                    let set_username = set_username.clone();
                    let set_imap_host = set_imap_host.clone();
                    let set_imap_port = set_imap_port.clone();
                    let set_smtp_host = set_smtp_host.clone();
                    let set_smtp_port = set_smtp_port.clone();
                    let set_microsoft_tenant = set_microsoft_tenant.clone();
                    let set_microsoft_client_id = set_microsoft_client_id.clone();
                    let set_remember_secret = set_remember_secret.clone();
                    let set_session_password = set_session_password.clone();
                    move || {
                        let selected = new_account_draft(AccountProvider::Microsoft365);
                        load_account_form(
                            &selected,
                            &set_selected_account_id,
                            &set_is_new_account,
                            &set_account_provider,
                            &set_display_name,
                            &set_email,
                            &set_username,
                            &set_imap_host,
                            &set_imap_port,
                            &set_smtp_host,
                            &set_smtp_port,
                            &set_microsoft_tenant,
                            &set_microsoft_client_id,
                            &set_remember_secret,
                            &set_session_password,
                            true,
                        );
                    }
                },
                {
                    let set_display_name = set_display_name.clone();
                    move |value| set_display_name.call(value)
                },
                {
                    let set_email = set_email.clone();
                    move |value| set_email.call(value)
                },
                {
                    let set_username = set_username.clone();
                    move |value| set_username.call(value)
                },
                {
                    let set_imap_host = set_imap_host.clone();
                    move |value| set_imap_host.call(value)
                },
                {
                    let set_imap_port = set_imap_port.clone();
                    move |value| set_imap_port.call(value)
                },
                {
                    let set_smtp_host = set_smtp_host.clone();
                    move |value| set_smtp_host.call(value)
                },
                {
                    let set_smtp_port = set_smtp_port.clone();
                    move |value| set_smtp_port.call(value)
                },
                {
                    let set_microsoft_tenant = set_microsoft_tenant.clone();
                    move |value| set_microsoft_tenant.call(value)
                },
                {
                    let set_microsoft_client_id = set_microsoft_client_id.clone();
                    move |value| set_microsoft_client_id.call(value)
                },
                {
                    let set_session_password = set_session_password.clone();
                    move |value| set_session_password.call(value)
                },
                {
                    let set_remember_secret = set_remember_secret.clone();
                    move |value| set_remember_secret.call(value)
                },
                {
                    let account = account.clone();
                    let session_password = session_password.clone();
                    let set_status = set_status.clone();
                    move || {
                        let result = connectors::test_imap_connection(&account, &session_password)
                            .unwrap_or_else(|error| format!("IMAP fallo: {error}"));
                        set_status.call(result);
                    }
                },
                {
                    let account = account.clone();
                    let session_password = session_password.clone();
                    let set_status = set_status.clone();
                    move || {
                        let result = connectors::fetch_imap_inbox_preview(&account, &session_password, 20)
                            .map(format_message_preview)
                            .unwrap_or_else(|error| format!("IMAP fallo: {error}"));
                        set_status.call(result);
                    }
                },
                {
                    let account = account.clone();
                    let session_password = session_password.clone();
                    let set_status = set_status.clone();
                    move || {
                        let draft = Draft {
                            to: account.email.clone(),
                            subject: "Prueba de Fluent Mail".to_string(),
                            body: "Este es un mensaje de prueba SMTP.".to_string(),
                            ..Draft::default()
                        };
                        let result = connectors::send_smtp_message(&account, &session_password, &draft)
                            .unwrap_or_else(|error| format!("SMTP fallo: {error}"));
                        set_status.call(result);
                    }
                },
                {
                    let account = account.clone();
                    let set_status = set_status.clone();
                    let set_microsoft_device_code = set_microsoft_device_code.clone();
                    let set_microsoft_access_token = set_microsoft_access_token.clone();
                    move || {
                        match connectors::start_microsoft_device_code(&account) {
                            Ok(code) => {
                                set_microsoft_device_code.call(code.device_code.clone());
                                set_microsoft_access_token.call(String::new());
                                set_status.call(format!(
                                    "{} Codigo: {}. Abre: {}",
                                    code.message, code.user_code, code.verification_uri
                                ));
                            }
                            Err(error) => set_status.call(format!("Microsoft 365 fallo: {error}")),
                        }
                    }
                },
                {
                    let account = account.clone();
                    let microsoft_device_code = microsoft_device_code.clone();
                    let set_microsoft_access_token = set_microsoft_access_token.clone();
                    let set_status = set_status.clone();
                    move || match connectors::poll_microsoft_token(&account, &microsoft_device_code)
                    {
                        Ok(token) => {
                            let profile = connectors::graph_profile(&token.access_token)
                                .map(|profile| {
                                    let mail = if profile.mail.trim().is_empty() {
                                        profile.user_principal_name
                                    } else {
                                        profile.mail
                                    };
                                    format!(
                                        "Login correcto: {} <{}>",
                                        profile.display_name, mail
                                    )
                                })
                                .unwrap_or_else(|error| {
                                    format!("Token obtenido, pero perfil fallo: {error}")
                                });
                            let saved_note =
                                save_microsoft_refresh_token_if_requested(
                                    &account,
                                    &token.refresh_token,
                                    remember_secret,
                                );
                            set_microsoft_access_token.call(token.access_token);
                            set_status.call(format!("{profile}{saved_note}"));
                        }
                        Err(error) => set_status.call(error),
                    }
                },
                {
                    let microsoft_access_token = microsoft_access_token.clone();
                    let set_status = set_status.clone();
                    move || {
                        let result = connectors::graph_inbox_preview(&microsoft_access_token, 20)
                            .map(format_message_preview)
                            .unwrap_or_else(|error| format!("Graph fallo: {error}"));
                        set_status.call(result);
                    }
                },
            ),
            button("Guardar cuenta")
                .icon(SymbolGlyph::Save)
                .accent()
                .on_click({
                    let account = account.clone();
                    let accounts = accounts.clone();
                    let initial_signature = initial_signature.clone();
                    let saved_signatures = initial_settings.signatures.clone();
                    let session_password = session_password.clone();
                    let set_accounts = set_accounts.clone();
                    let set_selected_account_id = set_selected_account_id.clone();
                    let set_is_new_account = set_is_new_account.clone();
                    let set_status = set_status.clone();
                    move || {
                        let signatures = if saved_signatures.is_empty() {
                            vec![initial_signature.clone()]
                        } else {
                            saved_signatures.clone()
                        };
                        let next_accounts =
                            services::upsert_mail_account(accounts.clone(), account.clone());
                        let settings = UserSettings {
                            accounts: next_accounts.clone(),
                            default_signature_name: initial_signature.name.clone(),
                            signatures,
                        };
                        let credentials_note =
                            save_or_clear_account_secret(&account, &session_password, remember_secret);
                        let message = storage::save_user_settings(&settings)
                            .map(|()| {
                                set_accounts.call(next_accounts);
                                set_selected_account_id.call(account.id.clone());
                                set_is_new_account.call(false);
                                format!("Cuenta guardada. Vuelve a Correo y pulsa Cargar correo. {credentials_note}")
                            })
                            .unwrap_or_else(|error| format!("No se pudo guardar: {error}"));
                        set_status.call(message);
                    }
                }),
            button("Eliminar cuenta")
                .icon(SymbolGlyph::Delete)
                .enabled(!is_new_account)
                .on_click({
                    let accounts = accounts.clone();
                    let account = account.clone();
                    let initial_signature = initial_signature.clone();
                    let saved_signatures = initial_settings.signatures.clone();
                    let set_accounts = set_accounts.clone();
                    let set_selected_account_id = set_selected_account_id.clone();
                    let set_is_new_account = set_is_new_account.clone();
                    let set_account_provider = set_account_provider.clone();
                    let set_display_name = set_display_name.clone();
                    let set_email = set_email.clone();
                    let set_username = set_username.clone();
                    let set_imap_host = set_imap_host.clone();
                    let set_imap_port = set_imap_port.clone();
                    let set_smtp_host = set_smtp_host.clone();
                    let set_smtp_port = set_smtp_port.clone();
                    let set_microsoft_tenant = set_microsoft_tenant.clone();
                    let set_microsoft_client_id = set_microsoft_client_id.clone();
                    let set_remember_secret = set_remember_secret.clone();
                    let set_session_password = set_session_password.clone();
                    let set_status = set_status.clone();
                    move || {
                        let next_accounts = services::remove_mail_account(&accounts, &account.id);
                        let signatures = if saved_signatures.is_empty() {
                            vec![initial_signature.clone()]
                        } else {
                            saved_signatures.clone()
                        };
                        let settings = UserSettings {
                            accounts: next_accounts.clone(),
                            default_signature_name: initial_signature.name.clone(),
                            signatures,
                        };
                        let message = storage::save_user_settings(&settings)
                            .map(|()| {
                                let _ = storage::clear_account_secrets(&account.id);
                                let _ = storage::clear_mail_cache(&account.id);
                                set_accounts.call(next_accounts.clone());
                                let next_selected = next_accounts
                                    .first()
                                    .cloned()
                                    .unwrap_or_else(|| new_account_draft(AccountProvider::ImapSmtp));
                                load_account_form(
                                    &next_selected,
                                    &set_selected_account_id,
                                    &set_is_new_account,
                                    &set_account_provider,
                                    &set_display_name,
                                    &set_email,
                                    &set_username,
                                    &set_imap_host,
                                    &set_imap_port,
                                    &set_smtp_host,
                                    &set_smtp_port,
                                    &set_microsoft_tenant,
                                    &set_microsoft_client_id,
                                    &set_remember_secret,
                                    &set_session_password,
                                    next_accounts.is_empty(),
                                );
                                "Cuenta eliminada.".to_string()
                            })
                            .unwrap_or_else(|error| format!("No se pudo eliminar: {error}"));
                        set_status.call(message);
                    }
                }),
            transient_status(&status),
        ))
        .spacing(14.0)
        .padding(Thickness::uniform(24.0))
        .max_width(760.0),
    )
    .into()
}

#[allow(clippy::too_many_arguments)]
fn load_account_form(
    account: &MailAccount,
    set_selected_account_id: &SetState<String>,
    set_is_new_account: &SetState<bool>,
    set_account_provider: &SetState<String>,
    set_display_name: &SetState<String>,
    set_email: &SetState<String>,
    set_username: &SetState<String>,
    set_imap_host: &SetState<String>,
    set_imap_port: &SetState<String>,
    set_smtp_host: &SetState<String>,
    set_smtp_port: &SetState<String>,
    set_microsoft_tenant: &SetState<String>,
    set_microsoft_client_id: &SetState<String>,
    set_remember_secret: &SetState<bool>,
    set_session_password: &SetState<String>,
    is_new_account: bool,
) {
    set_selected_account_id.call(account.id.clone());
    set_is_new_account.call(is_new_account);
    set_account_provider.call(account_provider_key(account.provider).to_string());
    set_display_name.call(account.display_name.clone());
    set_email.call(account.email.clone());
    set_username.call(account.username.clone());
    set_imap_host.call(account.imap_host.clone());
    set_imap_port.call(account.imap_port.to_string());
    set_smtp_host.call(account.smtp_host.clone());
    set_smtp_port.call(account.smtp_port.to_string());
    set_microsoft_tenant.call(account.microsoft_tenant.clone());
    set_microsoft_client_id.call(account.microsoft_client_id.clone());
    set_remember_secret
        .call(account.remember_credentials || storage::has_account_secret(&account.id));
    set_session_password.call(String::new());
}

fn account_list_panel<FSelect, FNewImap, FNewM365>(
    accounts: Vec<MailAccount>,
    selected_account_id: String,
    on_select: FSelect,
    on_new_imap: FNewImap,
    on_new_m365: FNewM365,
) -> Element
where
    FSelect: Fn(MailAccount) + Clone + 'static,
    FNewImap: Fn() + 'static,
    FNewM365: Fn() + 'static,
{
    let rows: Element = if accounts.is_empty() {
        empty_state(
            "Sin cuentas",
            "Crea una cuenta IMAP/SMTP o Microsoft 365 para empezar.",
        )
        .into()
    } else {
        vstack(
            accounts
                .iter()
                .map(|account| {
                    let saved = account.clone();
                    let on_select = on_select.clone();
                    let provider = provider_label(account.provider);
                    let selected = account.id == selected_account_id;
                    border(
                        hstack((
                            account_avatar(initials_for_account(account), account_label(account)),
                            vstack((
                                text_block(provider)
                                    .font_size(12.0)
                                    .foreground(ThemeRef::SecondaryText),
                                text_block(if selected {
                                    "Seleccionada para editar"
                                } else {
                                    "Abrir cuenta"
                                })
                                .font_size(11.0)
                                .foreground(ThemeRef::SecondaryText),
                            ))
                            .spacing(2.0),
                            button("Editar")
                                .icon(SymbolGlyph::Edit)
                                .subtle()
                                .on_click(move || on_select(saved.clone())),
                        ))
                        .spacing(10.0),
                    )
                    .padding(Thickness::uniform(10.0))
                    .corner_radius(8.0)
                    .background(if selected {
                        ThemeRef::ControlFillSecondary
                    } else {
                        ThemeRef::CardBackground
                    })
                    .border_brush(ThemeRef::CardStroke)
                    .border_thickness(Thickness::uniform(1.0))
                    .into()
                })
                .collect::<Vec<Element>>(),
        )
        .spacing(8.0)
        .into()
    };

    border(
        vstack((
            subtitle("Cuentas guardadas"),
            hstack((
                button("Nueva IMAP/SMTP")
                    .icon(SymbolGlyph::Add)
                    .on_click(on_new_imap),
                button("Nueva Microsoft 365")
                    .icon(SymbolGlyph::World)
                    .on_click(on_new_m365),
            ))
            .spacing(8.0),
            rows,
        ))
        .spacing(10.0),
    )
    .padding(Thickness::uniform(14.0))
    .corner_radius(8.0)
    .background(ThemeRef::LayerFill)
    .into()
}

fn accounts_settings_summary(accounts: &[MailAccount]) -> Element {
    let rows: Element = if accounts.is_empty() {
        empty_state(
            "No hay cuentas guardadas",
            "Abre Cuentas para anadir una cuenta IMAP/SMTP o Microsoft 365.",
        )
        .into()
    } else {
        vstack(
            accounts
                .iter()
                .map(|account| {
                    let has_secret =
                        account.remember_credentials || storage::has_account_secret(&account.id);
                    border(
                        hstack((
                            account_avatar(initials_for_account(account), account_label(account)),
                            vstack((
                                text_block(provider_label(account.provider))
                                    .font_size(12.0)
                                    .foreground(ThemeRef::SecondaryText),
                                text_block(if has_secret {
                                    "Credenciales guardadas cifradas"
                                } else {
                                    "Credenciales no persistidas"
                                })
                                .font_size(11.0)
                                .foreground(ThemeRef::SecondaryText),
                            ))
                            .spacing(2.0),
                        ))
                        .spacing(10.0),
                    )
                    .padding(Thickness::uniform(10.0))
                    .corner_radius(8.0)
                    .background(ThemeRef::CardBackground)
                    .border_brush(ThemeRef::CardStroke)
                    .border_thickness(Thickness::uniform(1.0))
                    .into()
                })
                .collect::<Vec<Element>>(),
        )
        .spacing(8.0)
        .into()
    };

    border(
        vstack((
            subtitle("Cuentas"),
            text_block(format!(
                "{} cuenta(s) configurada(s). La identidad, el proveedor y los secretos se editan desde Cuentas.",
                accounts.len()
            ))
            .wrap()
            .foreground(ThemeRef::SecondaryText),
            rows,
        ))
        .spacing(10.0),
    )
    .padding(Thickness::uniform(14.0))
    .corner_radius(8.0)
    .background(ThemeRef::LayerFill)
    .into()
}

fn signatures_page(_: &(), cx: &mut RenderCx) -> Element {
    let initial_settings = cx.use_memo((), storage::load_user_settings);
    let initial_signature = initial_settings
        .signatures
        .first()
        .cloned()
        .unwrap_or_default();
    let (signature_name, set_signature_name) = cx.use_state(initial_signature.name.clone());
    let (signature_body, set_signature_body) = cx.use_state(initial_signature.body.clone());
    let (status, set_status) = cx.use_state(String::new());
    let signature = Signature {
        name: if signature_name.trim().is_empty() {
            "Firma personal".to_string()
        } else {
            signature_name.clone()
        },
        body: signature_body.clone(),
        is_default: true,
    };

    scroll_viewer(
        vstack((
            title("Firmas"),
            signature_settings_panel(
                signature.clone(),
                move |value| set_signature_name.call(value),
                move |value| set_signature_body.call(value),
            ),
            button("Guardar firma")
                .icon(SymbolGlyph::Save)
                .accent()
                .on_click({
                    let signature = signature.clone();
                    let set_status = set_status.clone();
                    move || {
                        let settings = UserSettings {
                            accounts: initial_settings.accounts.clone(),
                            default_signature_name: signature.name.clone(),
                            signatures: vec![signature.clone()],
                        };
                        let message = storage::save_user_settings(&settings)
                            .map(|()| "Firma guardada. Se insertara al redactar.".to_string())
                            .unwrap_or_else(|error| format!("No se pudo guardar: {error}"));
                        set_status.call(message);
                    }
                }),
            transient_status(&status),
        ))
        .spacing(14.0)
        .padding(Thickness::uniform(24.0))
        .max_width(760.0),
    )
    .into()
}

fn settings_page(_: &(), cx: &mut RenderCx) -> Element {
    let initial_settings = cx.use_memo((), storage::load_user_settings);
    let cache_account = initial_settings
        .accounts
        .first()
        .cloned()
        .unwrap_or_default();
    let initial_signature = initial_settings
        .signatures
        .first()
        .cloned()
        .unwrap_or_default();
    let sync_status = LocalSyncStatusService::status();
    let metrics = services::startup_metrics(
        perf::elapsed_ms(),
        cached_message_count_for_settings(&initial_settings),
    );
    let initial_cache_summary = cache_summary_for_settings(&initial_settings);
    let (block_remote_images, set_block_remote_images) = cx.use_state(true);
    let (background_sync, set_background_sync) = cx.use_state(true);
    let (signature_name, set_signature_name) = cx.use_state(initial_signature.name.clone());
    let (signature_body, set_signature_body) = cx.use_state(initial_signature.body.clone());
    let (settings_status, set_settings_status) = cx.use_state(String::new());
    let (cache_summary, set_cache_summary) = cx.use_state(initial_cache_summary);
    let signature = Signature {
        name: if signature_name.trim().is_empty() {
            "Firma personal".to_string()
        } else {
            signature_name.clone()
        },
        body: signature_body.clone(),
        is_default: true,
    };

    vstack((
        title("Configuracion"),
        InfoBar::new("Cuentas separadas")
            .message("Las cuentas se crean, editan y eliminan desde Cuentas. Configuracion solo guarda preferencias locales y firmas.")
            .informational()
            .is_closable(false),
        accounts_settings_summary(&initial_settings.accounts),
        signature_settings_panel(
            signature.clone(),
            move |value| set_signature_name.call(value),
            move |value| set_signature_body.call(value),
        ),
        hstack((
            button("Guardar firmas y preferencias")
                .icon(SymbolGlyph::Save)
                .accent()
                .on_click({
                    let signature = signature.clone();
                    let set_settings_status = set_settings_status.clone();
                    move || {
                        let settings = UserSettings {
                            accounts: initial_settings.accounts.clone(),
                            default_signature_name: signature.name.clone(),
                            signatures: vec![signature.clone()],
                        };
                        let message = storage::save_user_settings(&settings)
                            .map(|()| {
                                format!(
                                    "Configuracion guardada en {}. Las cuentas se gestionan desde Cuentas.",
                                    storage::settings_path().display()
                                )
                            })
                            .unwrap_or_else(|error| format!("No se pudo guardar: {error}"));
                        set_settings_status.call(message);
                    }
                }),
            button("Recargar")
                .icon(SymbolGlyph::Sync)
                .on_click({
                    let set_settings_status = set_settings_status.clone();
                    move || {
                        let settings = storage::load_user_settings();
                        set_settings_status.call(format!(
                            "Configuracion cargada: {} cuenta(s), {} firma(s).",
                            settings.accounts.len(),
                            settings.signatures.len()
                        ));
                    }
                }),
        ))
        .spacing(8.0),
        transient_status(&settings_status),
        ToggleSwitch::new(block_remote_images)
            .header("Bloquear imagenes remotas")
            .on_changed(set_block_remote_images),
        ToggleSwitch::new(background_sync)
            .header("Sincronizacion en segundo plano")
            .on_changed(set_background_sync),
        vstack((
            subtitle("Rendimiento"),
            perf_panel(metrics.elapsed_ms, metrics.cached_messages, metrics.page_size),
            cache_panel(
                cache_summary.clone(),
                {
                    let account = cache_account.clone();
                    let set_cache_summary = set_cache_summary.clone();
                    move || set_cache_summary.call(cache_summary_for_account(&account))
                },
                {
                    let account = cache_account.clone();
                    let set_cache_summary = set_cache_summary.clone();
                    let set_settings_status = set_settings_status.clone();
                    move || {
                        let message = if account.id.trim().is_empty() {
                            "No hay ninguna cuenta guardada para limpiar cache.".to_string()
                        } else {
                            storage::clear_mail_cache(&account.id)
                                .map(|()| "Cache local de esta cuenta eliminada.".to_string())
                                .unwrap_or_else(|error| {
                                    format!("No se pudo limpiar la cache: {error}")
                                })
                        };
                        set_settings_status.call(message);
                        set_cache_summary.call(if account.id.trim().is_empty() {
                            "Guarda una cuenta para habilitar cache local de correo.".to_string()
                        } else {
                            cache_summary_for_account(&account)
                        });
                    }
                },
                {
                    let set_cache_summary = set_cache_summary.clone();
                    let set_settings_status = set_settings_status.clone();
                    move || {
                        let message = storage::clear_all_mail_caches()
                            .map(|()| {
                                "Todas las caches locales de correo han sido eliminadas."
                                    .to_string()
                            })
                            .unwrap_or_else(|error| {
                                format!("No se pudieron limpiar las caches: {error}")
                            });
                        set_settings_status.call(message);
                        set_cache_summary.call("No hay cache local de correo.".to_string());
                    }
                },
            ),
            sync_panel(
                sync_status.provider,
                sync_status.last_sync,
                sync_status.delta_token_hint,
            ),
            text_block("La bandeja usa virtual_list, paginas de 50 mensajes, busqueda local y carga diferida de adjuntos.")
                .wrap()
                .foreground(ThemeRef::SecondaryText),
        ))
        .spacing(10.0),
    ))
    .spacing(14.0)
    .padding(Thickness::uniform(24.0))
    .max_width(760.0)
    .into()
}

fn placeholder_page(props: &(&'static str, &'static str), _: &mut RenderCx) -> Element {
    empty_state(props.0, props.1)
        .padding(Thickness::uniform(24.0))
        .into()
}

fn state_banner(state: UiState, _query_elapsed_micros: u128) -> Element {
    match state {
        UiState::Loading => ProgressRing::indeterminate().into(),
        UiState::Empty => empty_state("Sin datos", "No hay elementos para mostrar.").into(),
        UiState::Error => InfoBar::new("Error")
            .message("No se pudo cargar la vista.")
            .error()
            .is_closable(false)
            .into(),
        UiState::Offline => InfoBar::new("Sin conexion")
            .message("Mostrando cache local.")
            .warning()
            .is_closable(false)
            .into(),
        UiState::Loaded => Element::Empty,
    }
}

fn transient_status(message: &str) -> Element {
    if message.trim().is_empty() {
        return Element::Empty;
    }

    InfoBar::new("Accion completada")
        .message(message)
        .success()
        .is_closable(false)
        .into()
}

#[allow(clippy::too_many_arguments)]
fn account_settings_panel<
    FImapProvider,
    FM365Provider,
    FDisplay,
    FEmail,
    FUsername,
    FImapHost,
    FImapPort,
    FSmtpHost,
    FSmtpPort,
    FTenant,
    FClientId,
    FPassword,
    FRememberSecret,
    FTestImap,
    FImapPreview,
    FTestSmtp,
    FM365Start,
    FM365Check,
    FM365Preview,
>(
    account: MailAccount,
    provider_key: String,
    session_password: String,
    remember_secret: bool,
    on_imap_provider: FImapProvider,
    on_m365_provider: FM365Provider,
    on_display: FDisplay,
    on_email: FEmail,
    on_username: FUsername,
    on_imap_host: FImapHost,
    on_imap_port: FImapPort,
    on_smtp_host: FSmtpHost,
    on_smtp_port: FSmtpPort,
    on_tenant: FTenant,
    on_client_id: FClientId,
    on_password: FPassword,
    on_remember_secret: FRememberSecret,
    on_test_imap: FTestImap,
    on_imap_preview: FImapPreview,
    on_test_smtp: FTestSmtp,
    on_m365_start: FM365Start,
    on_m365_check: FM365Check,
    on_m365_preview: FM365Preview,
) -> Element
where
    FImapProvider: Fn() + 'static,
    FM365Provider: Fn() + 'static,
    FDisplay: Fn(String) + 'static,
    FEmail: Fn(String) + 'static,
    FUsername: Fn(String) + 'static,
    FImapHost: Fn(String) + 'static,
    FImapPort: Fn(String) + 'static,
    FSmtpHost: Fn(String) + 'static,
    FSmtpPort: Fn(String) + 'static,
    FTenant: Fn(String) + 'static,
    FClientId: Fn(String) + 'static,
    FPassword: Fn(String) + 'static,
    FRememberSecret: Fn(bool) + 'static,
    FTestImap: Fn() + 'static,
    FImapPreview: Fn() + 'static,
    FTestSmtp: Fn() + 'static,
    FM365Start: Fn() + 'static,
    FM365Check: Fn() + 'static,
    FM365Preview: Fn() + 'static,
{
    let credentials_summary = credential_summary(&account);
    let provider_controls: Element = if provider_key == "m365" {
        vstack((
            text_box(account.microsoft_tenant)
                .header("Tenant")
                .placeholder("common, organizations o tenant id")
                .on_changed(on_tenant),
            text_box(account.microsoft_client_id)
                .header("Client ID")
                .placeholder("App Registration de Azure")
                .on_changed(on_client_id),
            button("Iniciar login Microsoft 365")
                .icon(SymbolGlyph::World)
                .accent()
                .on_click(on_m365_start),
            hstack((
                button("Comprobar login")
                    .icon(SymbolGlyph::Accept)
                    .on_click(on_m365_check),
                button("Leer inbox Graph")
                    .icon(SymbolGlyph::Mail)
                    .on_click(on_m365_preview),
            ))
            .spacing(8.0),
        ))
        .spacing(8.0)
        .into()
    } else {
        vstack((
            text_box(account.username)
                .header("Usuario")
                .placeholder("normalmente tu email")
                .on_changed(on_username),
            text_box(account.imap_host)
                .header("Servidor IMAP")
                .placeholder("imap.ejemplo.com")
                .on_changed(on_imap_host),
            text_box(account.imap_port.to_string())
                .header("Puerto IMAP")
                .placeholder("993")
                .on_changed(on_imap_port),
            text_box(account.smtp_host)
                .header("Servidor SMTP")
                .placeholder("smtp.ejemplo.com")
                .on_changed(on_smtp_host),
            text_box(account.smtp_port.to_string())
                .header("Puerto SMTP")
                .placeholder("587")
                .on_changed(on_smtp_port),
            PasswordBox::new()
                .value(session_password)
                .header("Contrasena de sesion")
                .placeholder("Opcional si ya esta guardada cifrada")
                .reveal_mode(PasswordRevealMode::Hidden)
                .reveal_button_enabled(true)
                .on_changed(on_password),
            hstack((
                button("Probar IMAP")
                    .icon(SymbolGlyph::Sync)
                    .on_click(on_test_imap),
                button("Leer inbox IMAP")
                    .icon(SymbolGlyph::Mail)
                    .on_click(on_imap_preview),
                button("Enviar prueba SMTP")
                    .icon(SymbolGlyph::Send)
                    .on_click(on_test_smtp),
            ))
            .spacing(8.0),
        ))
        .spacing(8.0)
        .into()
    };

    border(
        vstack((
            subtitle("Cuentas"),
            hstack((
                button("IMAP/SMTP")
                    .enabled(provider_key != "imap")
                    .on_click(on_imap_provider),
                button("Microsoft 365")
                    .enabled(provider_key != "m365")
                    .on_click(on_m365_provider),
            ))
            .spacing(8.0),
            text_box(account.display_name)
                .header("Nombre visible")
                .placeholder("Ej. Personal")
                .on_changed(on_display),
            text_box(account.email)
                .header("Email")
                .placeholder("nombre@dominio.com")
                .on_changed(on_email),
            check_box(remember_secret)
                .label("Recordar credenciales cifradas con mi inicio de sesion de Windows")
                .on_changed(on_remember_secret),
            text_block(credentials_summary)
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText)
                .wrap(),
            provider_controls,
        ))
        .spacing(10.0),
    )
    .padding(Thickness::uniform(14.0))
    .corner_radius(8.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .into()
}

fn signature_settings_panel<FName, FBody>(
    signature: Signature,
    on_name: FName,
    on_body: FBody,
) -> Element
where
    FName: Fn(String) + 'static,
    FBody: Fn(String) + 'static,
{
    border(
        vstack((
            subtitle("Firmas"),
            text_box(signature.name)
                .header("Nombre")
                .placeholder("Firma personal")
                .on_changed(on_name),
            rich_edit_box(signature.body)
                .header("Contenido")
                .placeholder("Tu firma")
                .height(140.0)
                .on_changed(on_body),
            text_block("La firma por defecto se inserta al redactar, responder y reenviar.")
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText)
                .wrap(),
        ))
        .spacing(10.0),
    )
    .padding(Thickness::uniform(14.0))
    .corner_radius(8.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .into()
}

fn parse_port(value: &str, fallback: u16) -> u16 {
    value.trim().parse::<u16>().unwrap_or(fallback)
}

fn mail_count_label(visible: usize, total: usize) -> String {
    if total == 0 {
        "Sin mensajes".to_string()
    } else {
        format!("{visible} de {total}")
    }
}

fn format_message_preview(messages: Vec<MailMessage>) -> String {
    if messages.is_empty() {
        return "Inbox conectada, sin mensajes recientes.".to_string();
    }

    let subjects = messages
        .iter()
        .take(3)
        .map(|message| message.subject.as_str())
        .collect::<Vec<_>>()
        .join(" | ");
    format!(
        "Inbox conectada: {} mensaje(s) recientes. Primeros asuntos: {}",
        messages.len(),
        subjects
    )
}

fn credential_summary(account: &MailAccount) -> String {
    let info = storage::account_secret_info(&account.id);
    let mut parts = Vec::new();

    if info.has_imap_smtp_password {
        parts.push("contrasena IMAP/SMTP cifrada");
    }
    if info.has_microsoft_refresh_token {
        parts.push("token Microsoft 365 cifrado");
    }

    if parts.is_empty() {
        "No hay credenciales guardadas para esta cuenta.".to_string()
    } else {
        format!(
            "Guardado: {}. {}.",
            parts.join(", "),
            cache_age_label(info.updated_at_epoch_secs)
        )
    }
}

fn save_or_clear_account_secret(
    account: &MailAccount,
    session_password: &str,
    remember_secret: bool,
) -> String {
    if !remember_secret {
        return storage::clear_account_secrets(&account.id)
            .map(|()| "Credenciales guardadas eliminadas.".to_string())
            .unwrap_or_else(|error| format!("No se pudieron eliminar credenciales: {error}"));
    }

    match account.provider {
        AccountProvider::ImapSmtp => {
            if !session_password.is_empty() {
                storage::save_imap_smtp_password(&account.id, session_password)
                    .map(|()| "Contrasena IMAP/SMTP cifrada y guardada.".to_string())
                    .unwrap_or_else(|error| {
                        format!("No se pudo guardar la contrasena cifrada: {error}")
                    })
            } else if storage::account_secret_info(&account.id).has_imap_smtp_password {
                "Contrasena IMAP/SMTP cifrada existente conservada.".to_string()
            } else {
                "Marca recordar y escribe la contrasena para guardarla cifrada.".to_string()
            }
        }
        AccountProvider::Microsoft365 => {
            "El refresh token se guardara cifrado al completar el login Microsoft 365.".to_string()
        }
    }
}

fn save_microsoft_refresh_token_if_requested(
    account: &MailAccount,
    refresh_token: &str,
    remember_secret: bool,
) -> String {
    if !remember_secret || refresh_token.trim().is_empty() {
        return String::new();
    }

    storage::save_microsoft_refresh_token(&account.id, refresh_token)
        .map(|()| " Refresh token cifrado guardado.".to_string())
        .unwrap_or_else(|error| format!(" No se pudo guardar token cifrado: {error}"))
}

fn cached_message_count_for_settings(settings: &UserSettings) -> usize {
    settings
        .accounts
        .first()
        .map(|account| storage::load_mail_cache_info(&account.id).message_count)
        .unwrap_or(0)
}

fn cache_summary_for_settings(settings: &UserSettings) -> String {
    settings
        .accounts
        .first()
        .map(cache_summary_for_account)
        .unwrap_or_else(|| "Guarda una cuenta para habilitar cache local de correo.".to_string())
}

fn cache_summary_for_account(account: &MailAccount) -> String {
    let info = storage::load_mail_cache_info(&account.id);
    if info.message_count == 0 {
        return format!(
            "No hay cache local para '{}'. Ruta preparada: {}",
            account_label(account),
            info.path.display()
        );
    }

    format!(
        "{} mensaje(s) en cache para '{}'. {}. Archivo: {}",
        info.message_count,
        account_label(account),
        cache_age_label(info.saved_at_epoch_secs),
        info.path.display()
    )
}

fn account_label(account: &MailAccount) -> String {
    if !account.email.trim().is_empty() {
        account.email.clone()
    } else if !account.username.trim().is_empty() {
        account.username.clone()
    } else if !account.display_name.trim().is_empty() {
        account.display_name.clone()
    } else {
        account.id.clone()
    }
}

fn provider_label(provider: AccountProvider) -> &'static str {
    match provider {
        AccountProvider::ImapSmtp => "IMAP/SMTP",
        AccountProvider::Microsoft365 => "Microsoft 365",
    }
}

fn account_provider_key(provider: AccountProvider) -> &'static str {
    match provider {
        AccountProvider::ImapSmtp => "imap",
        AccountProvider::Microsoft365 => "m365",
    }
}

fn new_account_draft(provider: AccountProvider) -> MailAccount {
    let mut account = MailAccount {
        id: format!("account-{}", unix_timestamp_millis()),
        provider,
        ..MailAccount::default()
    };

    if matches!(provider, AccountProvider::Microsoft365) {
        account.imap_host.clear();
        account.smtp_host.clear();
        account.username.clear();
        account.imap_port = 993;
        account.smtp_port = 587;
    }

    account
}

fn unix_timestamp_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default()
}

fn cache_age_label(saved_at_epoch_secs: Option<u64>) -> String {
    let Some(saved_at_epoch_secs) = saved_at_epoch_secs else {
        return "Fecha de cache no disponible".to_string();
    };
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(saved_at_epoch_secs);

    if now_secs <= saved_at_epoch_secs {
        return "Cache actualizada ahora".to_string();
    }

    let elapsed = now_secs - saved_at_epoch_secs;
    if elapsed < 60 {
        "Cache actualizada hace menos de un minuto".to_string()
    } else if elapsed < 3_600 {
        format!("Cache actualizada hace {} min", elapsed / 60)
    } else if elapsed < 86_400 {
        format!("Cache actualizada hace {} h", elapsed / 3_600)
    } else {
        format!("Cache actualizada hace {} dias", elapsed / 86_400)
    }
}

fn duration_label(elapsed_ms: u128) -> String {
    if elapsed_ms < 1_000 {
        format!("{elapsed_ms} ms")
    } else {
        format!("{:.1} s", elapsed_ms as f64 / 1_000.0)
    }
}

#[allow(dead_code)]
fn micros_label(elapsed_micros: u128) -> String {
    if elapsed_micros < 1_000 {
        format!("{elapsed_micros} us")
    } else {
        format!("{:.1} ms", elapsed_micros as f64 / 1_000.0)
    }
}

fn perf_panel(elapsed_ms: u128, cached_messages: usize, page_size: usize) -> Element {
    border(
        vstack((
            text_block(format!("Arranque observado: {elapsed_ms} ms")).semibold(),
            text_block(format!("Correo cargado: {cached_messages} mensajes")),
            text_block(format!("Pagina de bandeja: {page_size} mensajes")),
        ))
        .spacing(4.0),
    )
    .padding(Thickness::uniform(12.0))
    .corner_radius(8.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .into()
}

fn cache_panel<FRefresh, FClearAccount, FClearAll>(
    cache_summary: String,
    on_refresh: FRefresh,
    on_clear_account: FClearAccount,
    on_clear_all: FClearAll,
) -> Element
where
    FRefresh: Fn() + 'static,
    FClearAccount: Fn() + 'static,
    FClearAll: Fn() + 'static,
{
    border(
        vstack((
            text_block("Cache local").semibold(),
            text_block(cache_summary)
                .foreground(ThemeRef::SecondaryText)
                .wrap(),
            hstack((
                button("Actualizar")
                    .icon(SymbolGlyph::Sync)
                    .on_click(on_refresh),
                button("Limpiar cuenta")
                    .icon(SymbolGlyph::Delete)
                    .on_click(on_clear_account),
                button("Limpiar todo")
                    .icon(SymbolGlyph::Cancel)
                    .on_click(on_clear_all),
            ))
            .spacing(8.0),
        ))
        .spacing(8.0),
    )
    .padding(Thickness::uniform(12.0))
    .corner_radius(8.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .into()
}

fn sync_panel(provider: String, last_sync: String, delta_token_hint: String) -> Element {
    border(
        vstack((
            text_block(provider).semibold(),
            text_block(last_sync).foreground(ThemeRef::SecondaryText),
            text_block(format!("Delta: {delta_token_hint}"))
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText),
        ))
        .spacing(4.0),
    )
    .padding(Thickness::uniform(12.0))
    .corner_radius(8.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .into()
}

fn sender_display_name(sender: &str) -> String {
    // "Name <email@domain.com>" → "Name"
    // "email@domain.com" → "email" (part before @)
    if let Some(bracket) = sender.find(" <") {
        let name = sender[..bracket].trim().trim_matches('"').to_string();
        if !name.is_empty() {
            return name;
        }
    }
    if let Some(at) = sender.find('@') {
        return sender[..at].to_string();
    }
    sender.to_string()
}

// Returns the time portion (HH:MM) from ISO-8601 or RFC-2822 date strings.
fn mail_short_date(date: &str) -> String {
    // ISO 8601: "2026-06-01T12:45:00Z"
    if let Some(t) = date.find('T') {
        let time = &date[t + 1..];
        if time.len() >= 5 {
            return time[..5].to_string();
        }
    }
    // RFC 2822: "Mon, 01 Jun 2026 12:45:00 +0000" — scan tokens right-to-left for HH:MM
    for part in date.split_whitespace().rev() {
        if part.len() >= 5 && part.contains(':') {
            return part[..5.min(part.len())].to_string();
        }
    }
    if date.len() > 10 {
        date[..10].to_string()
    } else {
        date.to_string()
    }
}

fn folder_icon_glyph(folder_name: &str) -> SymbolGlyph {
    match folder_name {
        "Bandeja de entrada" => SymbolGlyph::Mail,
        "Favoritos" => SymbolGlyph::Flag,
        "Enviados" => SymbolGlyph::Send,
        "Borradores" => SymbolGlyph::Edit,
        "Archivo" => SymbolGlyph::Save,
        _ => SymbolGlyph::Mail,
    }
}

fn empty_state(title_text: &str, detail: &str) -> Border {
    border(
        vstack((
            text_block(title_text).font_size(22.0).semibold(),
            text_block(detail)
                .foreground(ThemeRef::SecondaryText)
                .wrap(),
        ))
        .spacing(8.0),
    )
    .padding(Thickness::uniform(24.0))
    .corner_radius(8.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
}
