//! Polish user-facing texts shared by the console client and the app.

use plulistentogether_protocol::{ErrorCode, ErrorInfo, Notice, Track};

use crate::connection::ConnStatus;

pub fn notice_text(n: &Notice) -> String {
    match n {
        Notice::CannotPlay {
            nick,
            title,
            reason,
        } => format!("{nick} nie może odtworzyć „{title}”: {reason}"),
        Notice::DownloadFailed { title, reason } => {
            format!("Nie udało się pobrać „{title}”: {reason}")
        }
        Notice::Truncated { added, total } => format!("Dodano pierwsze {added} z {total}"),
    }
}

pub fn status_text(s: &ConnStatus) -> String {
    match s {
        ConnStatus::Connecting => "Łączenie…".into(),
        ConnStatus::Connected => "Połączono".into(),
        ConnStatus::Reconnecting { attempt, .. } => format!("Łączenie ponownie ({attempt})…"),
        ConnStatus::Failed(e) => error_text(e),
    }
}

/// A sentence for the user; the server's own (English) message is never shown
/// except for codes where it carries the detail.
pub fn error_text(e: &ErrorInfo) -> String {
    use ErrorCode::*;
    match e.code {
        ProtocolMismatch => "Ta wersja aplikacji nie pasuje do serwera — zaktualizuj ją.".into(),
        BadServerKey => "Zły klucz serwera.".into(),
        SessionExists => "Sesja o tej nazwie już istnieje — dołącz do niej.".into(),
        NoSuchSession => "Nie ma takiej sesji (albo wygasła).".into(),
        BadPassword => "Zła nazwa sesji albo hasło.".into(),
        InvalidName => "Nieprawidłowa nazwa sesji albo nick.".into(),
        NotInSession => "Nie jesteś w żadnej sesji.".into(),
        AlreadyInSession => "Jesteś już w sesji.".into(),
        UnknownEntry => "Tego wpisu nie ma już w kolejce.".into(),
        InvalidIndex => "Nie można przesunąć wpisu w to miejsce.".into(),
        NothingToPlay => "Nie ma nic do odtworzenia.".into(),
        QueueFull => "Kolejka jest pełna.".into(),
        UnsupportedSource => "Nieobsługiwany link.".into(),
        SearchFailed => "Wyszukiwanie nie powiodło się.".into(),
        ResolveFailed => "Nie udało się odczytać linku.".into(),
        SessionFull => "Sesja jest pełna (maks. 20 osób).".into(),
        WeakPassword => "Hasło sesji musi mieć co najmniej 8 znaków.".into(),
        TooManyAttempts => "Za dużo nieudanych prób — spróbuj ponownie za kilka minut.".into(),
        // Client-side failures reuse this code (see `connection::local_error`).
        BadMessage if matches!(e.message.as_str(), "not connected" | "timeout") => {
            "Brak połączenia z serwerem.".into()
        }
        BadMessage => "Serwer odrzucił to polecenie.".into(),
    }
}

/// "Artist, Artist - Title"; just the title when there are no artists.
pub fn artists(t: &Track) -> String {
    if t.artists.is_empty() {
        t.title.clone()
    } else {
        format!("{} - {}", t.artists.join(", "), t.title)
    }
}

pub fn mmss(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [ErrorCode; 19] = [
        ErrorCode::ProtocolMismatch,
        ErrorCode::BadServerKey,
        ErrorCode::SessionExists,
        ErrorCode::NoSuchSession,
        ErrorCode::BadPassword,
        ErrorCode::InvalidName,
        ErrorCode::NotInSession,
        ErrorCode::AlreadyInSession,
        ErrorCode::UnknownEntry,
        ErrorCode::InvalidIndex,
        ErrorCode::NothingToPlay,
        ErrorCode::QueueFull,
        ErrorCode::UnsupportedSource,
        ErrorCode::SearchFailed,
        ErrorCode::ResolveFailed,
        ErrorCode::BadMessage,
        ErrorCode::SessionFull,
        ErrorCode::WeakPassword,
        ErrorCode::TooManyAttempts,
    ];

    #[test]
    fn every_error_code_has_a_polish_sentence() {
        for code in ALL {
            let text = error_text(&ErrorInfo::new(code, "english detail"));
            let name = format!("{code:?}");
            assert!(!text.is_empty());
            assert!(!text.contains(&name), "{text} leaks {name}");
            assert!(!text.contains("english detail"), "{text}");
            assert!(text.ends_with('.'), "{text}");
        }
    }

    #[test]
    fn specific_errors() {
        let e = |c, m: &str| error_text(&ErrorInfo::new(c, m));
        assert_eq!(e(ErrorCode::BadServerKey, ""), "Zły klucz serwera.");
        assert_eq!(e(ErrorCode::BadPassword, ""), "Zła nazwa sesji albo hasło.");
        assert_eq!(
            e(ErrorCode::BadMessage, "not connected"),
            "Brak połączenia z serwerem."
        );
        assert_eq!(
            e(ErrorCode::BadMessage, "timeout"),
            "Brak połączenia z serwerem."
        );
    }

    #[test]
    fn formatting() {
        assert_eq!(mmss(83_000), "1:23");
        assert_eq!(mmss(0), "0:00");
        assert_eq!(
            notice_text(&Notice::Truncated {
                added: 100,
                total: 250
            }),
            "Dodano pierwsze 100 z 250"
        );
        let t = Track {
            source: plulistentogether_protocol::Source::Youtube,
            id: "x".into(),
            title: "T".into(),
            artists: vec!["A".into(), "B".into()],
            duration_ms: 1,
            artwork_url: None,
        };
        assert_eq!(artists(&t), "A, B - T");
    }

    #[test]
    fn status_texts() {
        assert_eq!(status_text(&ConnStatus::Connected), "Połączono");
        assert_eq!(
            status_text(&ConnStatus::Reconnecting {
                attempt: 3,
                last_error: "x".into()
            }),
            "Łączenie ponownie (3)…"
        );
        assert_eq!(
            status_text(&ConnStatus::Failed(ErrorInfo::new(
                ErrorCode::BadPassword,
                ""
            ))),
            "Zła nazwa sesji albo hasło."
        );
    }
}
