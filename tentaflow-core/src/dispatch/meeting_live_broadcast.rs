// =============================================================================
// Plik: dispatch/meeting_live_broadcast.rs
// Opis: Globalny tokio broadcast channel dla MeetingLiveEvent. Router po
//       sukcesie `persist_meeting_event` publikuje event; ws_binary
//       per-connection subskrybuje i pushuje jako unsolicited frame do
//       klienta - dashboard GUI aktualizuje widok live meetingu bez
//       pollowania. Filtr ownership (owner_user_id sesji) jest stosowany
//       po stronie writer task zanim frame trafi na socket.
// =============================================================================

use std::sync::OnceLock;
use tentaflow_protocol::MeetingLiveEvent;
use tokio::sync::broadcast;

/// Pojemnosc bufora - gdy subscriber sie laguje, najstarsze eventy sa
/// droppowane. 256 bo meeting sypie szybkimi eventami (transcript entry co
/// ~sekunde per speaker + summary co 10-15s).
const CHANNEL_CAPACITY: usize = 256;

static SENDER: OnceLock<broadcast::Sender<MeetingLiveEvent>> = OnceLock::new();

fn channel() -> &'static broadcast::Sender<MeetingLiveEvent> {
    SENDER.get_or_init(|| {
        let (tx, _rx) = broadcast::channel(CHANNEL_CAPACITY);
        tx
    })
}

/// Publikuje event - kazdy aktywny subscriber go dostanie. No-op gdy brak
/// subscriberow (send zwraca Err, ignorujemy).
pub fn publish(event: MeetingLiveEvent) {
    let _ = channel().send(event);
}

/// Tworzy nowy receiver - kazde WS connection wola raz. Writer task filtruje
/// eventy po ownership przed wyslaniem do klienta.
pub fn subscribe() -> broadcast::Receiver<MeetingLiveEvent> {
    channel().subscribe()
}

