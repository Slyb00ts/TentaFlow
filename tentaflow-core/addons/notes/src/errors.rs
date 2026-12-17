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
    NoIdentity,
    UnknownDraft,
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
    LinkSelf,
    LinkTargetMissing,
    JobStopped,
    JobQuota,
    TagInvalid,
    TagSame,
    FolderNameEmpty,
    FolderNameLong {
        max_chars: usize,
    },
    FolderMissing,
    FolderCycle,
    ShareOwner,
    ShareGroup,
    ShareUser,
    ShareOrgRead,
    ShareOrgSubject,
    ShareDuplicate,
    ShareAccessUnknown,
    ShareSubjectUnknown,
    SuggestionGone,
    SuggestionNoAccess,
    MergeGone,
    MergeNoAccess,
    MergeEntityMissing,
    MergeChanged,
    /// Storage or another host service failed. `context` names the step
    /// (no user text); `detail` is the technical message, for the log only.
    Internal {
        context: &'static str,
        detail: String,
    },
}

impl NotesError {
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
            NoIdentity => "notes.errors.no_identity",
            UnknownDraft => "notes.errors.unknown_draft",
            TitleTooLong { .. } => "notes.errors.title_too_long",
            ContentTooLong { .. } => "notes.errors.content_too_long",
            OwnerPin => "notes.errors.owner_pin",
            OwnerTrash => "notes.errors.owner_trash",
            OwnerRestore => "notes.errors.owner_restore",
            OwnerPurge => "notes.errors.owner_purge",
            OwnerMove => "notes.errors.owner_move",
            OwnerShare => "notes.errors.owner_share",
            PurgeNotTrashed => "notes.errors.purge_not_trashed",
            LinkSelf => "notes.errors.link_self",
            LinkTargetMissing => "notes.errors.link_target_missing",
            JobStopped => "notes.errors.job_stopped",
            JobQuota => "notes.errors.job_quota",
            TagInvalid => "notes.errors.tag_invalid",
            TagSame => "notes.errors.tag_same",
            FolderNameEmpty => "notes.errors.folder_name_empty",
            FolderNameLong { .. } => "notes.errors.folder_name_long",
            FolderMissing => "notes.errors.folder_missing",
            FolderCycle => "notes.errors.folder_cycle",
            ShareOwner => "notes.errors.share_owner",
            ShareGroup => "notes.errors.share_group",
            ShareUser => "notes.errors.share_user",
            ShareOrgRead => "notes.errors.share_org_read",
            ShareOrgSubject => "notes.errors.share_org_subject",
            ShareDuplicate => "notes.errors.share_duplicate",
            ShareAccessUnknown => "notes.errors.share_access_unknown",
            ShareSubjectUnknown => "notes.errors.share_subject_unknown",
            SuggestionGone => "notes.errors.suggestion_gone",
            SuggestionNoAccess => "notes.errors.suggestion_no_access",
            MergeGone => "notes.errors.merge_gone",
            MergeNoAccess => "notes.errors.merge_no_access",
            MergeEntityMissing => "notes.errors.merge_entity_missing",
            MergeChanged => "notes.errors.merge_changed",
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
            NoIdentity => f.write_str("Brak tożsamości użytkownika dla tej akcji."),
            UnknownDraft => f.write_str("Nieznany szkic notatki."),
            TitleTooLong { max_chars } => write!(f, "Tytuł może mieć najwyżej {max_chars} znaków."),
            ContentTooLong { max_kb } => write!(f, "Treść może mieć najwyżej {max_kb} KB."),
            OwnerPin => f.write_str("Tylko właściciel może przypiąć notatkę."),
            OwnerTrash => f.write_str("Tylko właściciel może przenieść notatkę do kosza."),
            OwnerRestore => f.write_str("Tylko właściciel może przywrócić notatkę."),
            OwnerPurge => f.write_str("Tylko właściciel może usunąć notatkę trwale."),
            OwnerMove => f.write_str("Tylko właściciel może przenosić notatkę do folderu."),
            OwnerShare => f.write_str("Tylko właściciel może zmieniać udostępnianie."),
            PurgeNotTrashed => f.write_str("Trwale można usunąć tylko notatkę z kosza."),
            LinkSelf => f.write_str("Nie można powiązać notatki z samą sobą."),
            LinkTargetMissing => {
                f.write_str("Wybrana notatka nie istnieje lub nie masz do niej dostępu.")
            }
            JobStopped => f.write_str("Zadanie przerwane."),
            JobQuota => f.write_str("Za dużo zadań w toku - spróbuj za chwilę."),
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
            SuggestionGone => f.write_str("Sugestia nie istnieje albo została już rozstrzygnięta."),
            SuggestionNoAccess => f.write_str("Brak dostępu do encji tej sugestii."),
            MergeGone => f.write_str("Scalenie nie istnieje albo zostało już cofnięte."),
            MergeNoAccess => f.write_str("Brak dostępu do encji tego scalenia."),
            MergeEntityMissing => f.write_str("Encja scalenia nie istnieje."),
            MergeChanged => f.write_str("Scalenie zostało już zmienione innym scaleniem."),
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
