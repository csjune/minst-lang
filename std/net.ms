// std.net — Zero-CRT IPv4 endpoint parsing and TCP streams and loopback listeners backed by lml/net

use std.str

extern fn __minst_net_tcp_recv(fd: i64, cap: usize, timeout_ms: i32) -> Result<[u8], str>

extern fn __minst_net_send_timeout(fd: i64, data: [u8], timeout_ms: i32) -> bool

extern fn lml_tcp_listen_loopback(port: i32, mut bound_port: i32) -> i64

extern fn lml_tcp_accept_nonblock(fd: i64) -> i64

pub type Endpoint {
    pub ip_be: u32
    pub port: u16
}

pub fn parse_endpoint(host_port: str) -> Result<Endpoint, str> {
    if !str.is_c_string(host_port) {
        return err("invalid IPv4 endpoint")
    }
    let packed = __minst_net_parse_ipv4_endpoint(host_port)?
    let ip_be = (packed >> 32) as u32
    let port = (packed & 65535) as u16
    return ok(Endpoint { ip_be, port })
}

pub type TcpStream : Drop {
    pub fd: i64

    pub fn connect(endpoint: str, timeout_secs: i32) -> Result<TcpStream, str> {
        let ep = parse_endpoint(endpoint)?
        return TcpStream.connect_ipv4(ep.ip_be, ep.port, timeout_secs)
    }

    pub fn connect_ipv4(ip_be: u32, port: u16, timeout_secs: i32) -> Result<TcpStream, str> {
        let fd = __minst_net_tcp_connect(ip_be, port, timeout_secs)?
        return ok(TcpStream { fd })
    }

    pub fn send_bytes(self, data: [u8]) -> Result<(), str> {
        if self.fd < 0 {
            return err("tcp stream is closed")
        }
        return __minst_net_tcp_send(self.fd, data)
    }

    pub fn send_text(self, data: str) -> Result<(), str> {
        if self.fd < 0 {
            return err("tcp stream is closed")
        }
        return __minst_net_tcp_send_str(self.fd, data)
    }

    pub fn recv_bytes(self, max_bytes: usize) -> Result<[u8], str> {
        if self.fd < 0 {
            return err("tcp stream is closed")
        }
        return __minst_net_tcp_recv(self.fd, max_bytes, -1)
    }

    pub fn recv_bytes_timeout(self, max_bytes: usize, timeout_ms: i32) -> Result<[u8], str> {
        if self.fd < 0 || timeout_ms <= 0 {
            return err("expected open stream and positive timeout")
        }
        return __minst_net_tcp_recv(self.fd, max_bytes, timeout_ms)
    }

    pub fn send_bytes_timeout(self, data: [u8], timeout_ms: i32) -> Result<(), str> {
        if self.fd < 0 || timeout_ms <= 0 {
            return err("expected open stream and positive timeout")
        }
        if !__minst_net_send_timeout(self.fd, data, timeout_ms) {
            return err("tcp send timed out or failed")
        }
        return ok(())
    }

    pub fn recv_text(self, max_bytes: usize) -> Result<str, str> {
        let bs = self.recv_bytes(max_bytes)?
        return str.from_bytes(bs)
    }

    pub fn close(mut self) {
        if self.fd >= 0 {
            __minst_net_tcp_close(self.fd)
            self.fd = -1
        }
    }

    pub fn drop(mut self) {
        self.close()
    }
}

pub type TcpListener : Drop {
    fd: i64
    pub port: u16

    pub fn bind_loopback(port: u16) -> Result<TcpListener, str> {
        var bound: i32 = 0
        let fd = lml_tcp_listen_loopback(port as i32, mut bound)
        if fd < 0 {
            return err("tcp listen failed")
        }
        return ok(TcpListener { fd, port: bound as u16 })
    }

    pub fn try_accept(self) -> Result<TcpStream?, str> {
        if self.fd < 0 {
            return err("tcp listener is closed")
        }
        let fd = lml_tcp_accept_nonblock(self.fd)
        if fd == -1 {
            return ok(none)
        }
        if fd < 0 {
            return err("tcp accept failed")
        }
        return ok(some(TcpStream { fd }))
    }

    pub fn close(mut self) {
        if self.fd >= 0 {
            __minst_net_tcp_close(self.fd)
            self.fd = -1
        }
    }

    pub fn drop(mut self) {
        self.close()
    }
}
