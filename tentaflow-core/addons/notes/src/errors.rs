// =============================================================================
// File: addons/notes/src/errors.rs
// Purpose: the one error type of the Notes data layer. Every refusal a user
//          can meet has its own variant with an i18n key (the panel shows
//          only the key) and a Polish sentence (what the agent tools read);
//          a failure of storage or another host service is `Internal`, whose
//          technical detail goes to the log at the point the error is
//          reported and never to a user or a tool.
// Example: return Err(NotesError::NoWrite);
//          sql_exec(sql, &p).map_err(|e| NotesError::internal("note write", e))?;
// =============================================================================

use std::fmt;

/// Why a Notes operation did not happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotesError {
    NotFound,
    EmptyNote,
    NoWrite,
    PermissionDenied,
    NoIdentity,
    UnknownDraft,
    StorageUnavailable,
    VaultInvalid,
    VaultFiles,
    VaultEmpty,
    PropertiesChanged,
    PropertiesInvalid,
    TemplateMissing,
    DailyTrashed,
    TitleTooLong {
        max_chars: usize,
    },
    ContentTooLong {
        max_kb: usize,
    },
    OwnerPin,
    OwnerTrash,
    OwnerRestore,
    OwnerPurge,
    OwnerMove,
    OwnerShare,
    PurgeNotTrashed,
    IndexBuilding,
    JobStopped,
    JobQuota,
    TagsLimit,
    TagInvalid,
    TagSame,
    FolderNameEmpty,
    FolderNameLong {
        max_chars: usize,
    },
    FolderMissing,
    FolderCycle,
    ShareIndex,
    ShareChanged,
    ShareProject,
    ShareOwner,
    ShareGroup,
    ShareUser,
    ShareOrgRead,
    ShareOrgSubject,
    ShareDuplicate,
    ShareAccessUnknown,
    ShareSubjectUnknown,
    /// Storage or another host service failed. `context` names the step
    /// (no user text); `detail` is the technical message, for the log only.
    Internal {
        context: &'static str,
        detail: String,
    },
}

impl NotesError {
    /// A refusal by the host is actionable without exposing its details.
    pub fn from_host(context: &'static str, cause: tentaflow_addon_sdk::AbiError) -> Self {
        match cause {
            tentaflow_addon_sdk::AbiError::Permission => Self::PermissionDenied,
            _ => Self::internal(context, cause),
        }
    }

    /// An `Internal` error of step `context` with the cause's text.
    pub fn internal(context: &'static str, cause: impl fmt::Display) -> Self {
        NotesError::Internal {
            context,
            detail: cause.to_string(),
        }
    }

    /// The i18n key the panel shows.
    pub fn key(&self) -> &'static str {
        use NotesError::*;
        match self {
            NotFound => "notes.errors.not_found",
            EmptyNote => "notes.errors.empty_note",
            NoWrite => "notes.errors.no_write",
            PermissionDenied => "notes.client.denied",
            NoIdentity => "notes.errors.no_identity",
            UnknownDraft => "notes.errors.unknown_draft",
            StorageUnavailable => "notes.vault.unavailable",
            VaultInvalid => "notes.vault.invalid",
            VaultFiles => "notes.vault.files",
            VaultEmpty => "notes.vault.empty",
            PropertiesChanged => "notes.props.changed",
            PropertiesInvalid => "notes.props.invalid",
            TemplateMissing => "notes.templates.missing",
            DailyTrashed => "notes.templates.trashed",
            TitleTooLong { .. } => "notes.errors.title_too_long",
            ContentTooLong { .. } => "notes.errors.content_too_long",
            OwnerPin => "notes.errors.owner_pin",
            OwnerTrash => "notes.errors.owner_trash",
            OwnerRestore => "notes.errors.owner_restore",
            OwnerPurge => "notes.errors.owner_purge",
            OwnerMove => "notes.errors.owner_move",
            OwnerShare => "notes.errors.owner_share",
            PurgeNotTrashed => "notes.errors.purge_not_trashed",
            IndexBuilding => "notes.errors.index_building",
            JobStopped => "notes.errors.job_stopped",
            JobQuota => "notes.errors.job_quota",
            TagsLimit => "notes.errors.tags_limit",
            TagInvalid => "notes.errors.tag_invalid",
            TagSame => "notes.errors.tag_same",
            FolderNameEmpty => "notes.errors.folder_name_empty",
            FolderNameLong { .. } => "notes.errors.folder_name_long",
            FolderMissing => "notes.errors.folder_missing",
            FolderCycle => "notes.errors.folder_cycle",
            ShareIndex => "notes.errors.share_index",
            ShareChanged => "notes.errors.share_changed",
            ShareProject => "notes.errors.share_project",
            ShareOwner => "notes.errors.share_owner",
            ShareGroup => "notes.errors.share_group",
            ShareUser => "notes.errors.share_user",
            ShareOrgRead => "notes.errors.share_org_read",
            ShareOrgSubject => "notes.errors.share_org_subject",
            ShareDuplicate => "notes.errors.share_duplicate",
            ShareAccessUnknown => "notes.errors.share_access_unknown",
            ShareSubjectUnknown => "notes.errors.share_subject_unknown",
            Internal { .. } => "notes.errors.internal",
        }
    }

    /// Text of the error for the log: an internal error's detail, else the
    /// sentence.
    pub fn log_text(&self) -> String {
        self.log_detail().unwrap_or_else(|| self.to_string())
    }

    /// The technical detail to log, `None` for a refusal (nothing to log).
    pub fn log_detail(&self) -> Option<String> {
        match self {
            NotesError::Internal { context, detail } => Some(format!("{context}: {detail}")),
            _ => None,
        }
    }
}

/// The Polish sentence the agent tools return. An `Internal` error names
/// only its step.
impl fmt::Display for NotesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use NotesError::*;
        match self {
            NotFound => f.write_str("Notatka nie istnieje lub nie masz do niej dostępu."),
            EmptyNote => f.write_str("Podaj tytuł lub treść notatki."),
            NoWrite => f.write_str("Brak uprawnień do edycji tej notatki."),
            PermissionDenied => {
                f.write_str("Serwer odmówił wykonania operacji. Sprawdź uprawnienia.")
            }
            NoIdentity => f.write_str("Brak tożsamości użytkownika dla tej akcji."),
            UnknownDraft => f.write_str("Nieznany szkic notatki."),
            VaultInvalid => f.write_str("Nieprawidłowy plik Markdown lub ZIP."),
            StorageUnavailable => {
                f.write_str("Magazyn notatek jest niedostępny. Spróbuj ponownie za chwilę.")
            }
            VaultFiles => f.write_str("Nie udało się przenieść załączników notatki."),
            VaultEmpty => f.write_str("Brak notatek do przeniesienia."),
            PropertiesChanged => f.write_str("Właściwości notatki zmieniły się podczas edycji."),
            PropertiesInvalid => f.write_str("Nieprawidłowe właściwości notatki."),
            TemplateMissing => f.write_str("Nie znaleziono szablonu."),
            DailyTrashed => f.write_str("Dzisiejsza notatka jest w koszu."),
            TitleTooLong { max_chars } => write!(f, "Tytuł może mieć najwyżej {max_chars} znaków."),
            ContentTooLong { max_kb } => write!(f, "Treść może mieć najwyżej {max_kb} KB."),
            OwnerPin => f.write_str("Tylko właściciel może przypiąć notatkę."),
            OwnerTrash => f.write_str("Tylko właściciel może przenieść notatkę do kosza."),
            OwnerRestore => f.write_str("Tylko właściciel może przywrócić notatkę."),
            OwnerPurge => f.write_str("Tylko właściciel może usunąć notatkę trwale."),
            OwnerMove => f.write_str("Tylko właściciel może przenosić notatkę do folderu."),
            OwnerShare => f.write_str("Tylko właściciel może zmieniać udostępnianie."),
            PurgeNotTrashed => f.write_str("Trwale można usunąć tylko notatkę z kosza."),
            IndexBuilding => f.write_str("Trwa indeksowanie notatek."),
            JobStopped => f.write_str("Zadanie przerwane."),
            JobQuota => f.write_str("Za dużo zadań w toku - spróbuj za chwilę."),
            TagsLimit => f.write_str("Notatka może mieć najwyżej 32 tagi."),
            TagInvalid => f.write_str(
                "Tag może zawierać litery, cyfry, '-', '_' i '/' (co najmniej jedna litera).",
            ),
            TagSame => f.write_str("Tagu nie można przenieść pod niego samego."),
            FolderNameEmpty => f.write_str("Nazwa folderu nie może być pusta."),
            FolderNameLong { max_chars } => {
                write!(f, "Nazwa folderu może mieć najwyżej {max_chars} znaków.")
            }
            FolderMissing => f.write_str("Folder nie istnieje."),
            FolderCycle => {
                f.write_str("Nie można przenieść folderu do niego samego ani do jego podfolderu.")
            }
            ShareIndex => {
                f.write_str("Dostępy zapisano. Nie udało się odświeżyć indeksu wyszukiwania.")
            }
            ShareChanged => {
                f.write_str("Uprawnienia zmieniły się podczas edycji. Otwórz okno ponownie.")
            }
            ShareProject => f.write_str("Ten projekt jest niedostępny. Sprawdź swoje uprawnienia."),
            ShareOwner => {
                f.write_str("Właściciel ma zawsze pełny dostęp - nie dodawaj go do listy.")
            }
            ShareGroup => f.write_str("Wybrana grupa nie istnieje w katalogu."),
            ShareUser => {
                f.write_str("Wybrany użytkownik nie istnieje w katalogu lub jest nieaktywny.")
            }
            ShareOrgRead => f.write_str("Udostępnienie całej organizacji jest tylko do odczytu."),
            ShareOrgSubject => f.write_str("Wpis organizacyjny nie może wskazywać podmiotu."),
            ShareDuplicate => f.write_str("Ten sam podmiot występuje na liście dwa razy."),
            ShareAccessUnknown => f.write_str("Nieznany poziom dostępu."),
            ShareSubjectUnknown => f.write_str("Nieznany typ podmiotu."),
            Internal { context, .. } => write!(f, "Błąd wewnętrzny dodatku Notatki ({context})."),
        }
    }
}

impl std::error::Error for NotesError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_detail_reaches_only_the_log() {
        let e = NotesError::internal("note read", "SQLITE_BUSY: database is locked");
        assert_eq!(e.key(), "notes.errors.internal");
        assert!(!e.to_string().contains("SQLITE"));
        assert_eq!(
            e.log_detail().unwrap(),
            "note read: SQLITE_BUSY: database is locked"
        );
        assert_eq!(NotesError::NoWrite.log_detail(), None);
    }
}
