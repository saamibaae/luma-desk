//! Wake the active stream worker on inbound UDP, even between media ticks.
//! No helper threads or system-wide timer resolution changes.
use std::{net::UdpSocket, os::windows::io::AsRawSocket, ptr::null, time::Duration};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
    Networking::WinSock::*,
    System::Threading::*,
};

pub(super) struct PacketWait<'a> {
    socket: &'a UdpSocket,
    read: WSAEVENT,
    timer: HANDLE,
}

impl<'a> PacketWait<'a> {
    pub(super) fn new(socket: &'a UdpSocket) -> Option<Self> {
        // The session already owns a nonblocking socket. Associate only
        // FD_READ so outgoing video never wakes the receive path.
        unsafe {
            let timer = CreateWaitableTimerExW(
                null(),
                null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            );
            if timer.is_null() {
                return None;
            }
            let read = WSACreateEvent();
            if read == WSA_INVALID_EVENT {
                CloseHandle(timer);
                return None;
            }
            let wait = Self {
                socket,
                read,
                timer,
            };
            (WSAEventSelect(socket.as_raw_socket() as SOCKET, read, FD_READ as i32) == 0)
                .then_some(wait)
        }
    }

    /// true for a read notification, false for a timer, None to use the
    /// existing sleep fallback if the Windows wait API fails.
    pub(super) fn wait(&self, duration: Duration) -> Option<bool> {
        let due = -((duration.as_nanos() / 100).max(1) as i64);
        let handles = [self.read as HANDLE, self.timer];
        unsafe {
            if SetWaitableTimer(self.timer, &due, 0, None, null(), 0) == 0 {
                return None;
            }
            let cause = WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE);
            if cause == WAIT_OBJECT_0 {
                // Reset the event atomically with reading its flags. The
                // regular receive loop still validates peer and packet.
                let mut events = WSANETWORKEVENTS::default();
                if WSAEnumNetworkEvents(
                    self.socket.as_raw_socket() as SOCKET,
                    self.read,
                    &mut events,
                ) == 0
                {
                    return Some(true);
                }
            }
            (cause == WAIT_OBJECT_0 + 1).then_some(false)
        }
    }
}

impl Drop for PacketWait<'_> {
    fn drop(&mut self) {
        unsafe {
            WSAEventSelect(self.socket.as_raw_socket() as SOCKET, WSA_INVALID_EVENT, 0);
            WSACloseEvent(self.read);
            CloseHandle(self.timer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_wakes_media_wait_and_remains_readable() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        let wake = PacketWait::new(&socket).unwrap();
        for byte in [1, 2] {
            sender
                .send_to(&[byte], socket.local_addr().unwrap())
                .unwrap();
            assert!(
                wake.wait(Duration::from_millis(100)).unwrap(),
                "slept through a packet"
            );
            let mut buf = [0u8];
            assert_eq!(socket.recv_from(&mut buf).unwrap().0, 1);
            assert_eq!(buf, [byte]);
            assert!(
                !wake.wait(Duration::from_millis(1)).unwrap(),
                "stale notification"
            );
        }
    }
}
