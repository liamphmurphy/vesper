import Darwin
import Foundation

/// POSIX/Darwin Unix domain socket and `SCM_RIGHTS` file-descriptor passing
/// helpers matching `rust/crates/vesper-microvm/src/microvm/vz_client.rs`.
enum UnixSocketFD {
    /// Darwin's `__DARWIN_ALIGN32(p)` macro from `<sys/socket.h>`:
    /// control headers and payloads are 4-byte aligned on macOS.
    static func align32(_ n: Int) -> Int {
        let mask = MemoryLayout<UInt32>.size - 1
        return (n + mask) & ~mask
    }

    static var cmsgHeaderAligned: Int {
        align32(MemoryLayout<cmsghdr>.size)
    }

    static func cmsgLen(_ dataLen: Int) -> Int {
        cmsgHeaderAligned + dataLen
    }

    static func cmsgSpace(_ dataLen: Int) -> Int {
        cmsgHeaderAligned + align32(dataLen)
    }

    /// Disables `SIGPIPE` on a Darwin socket so writes to closed peers return `EPIPE`.
    static func setNoSigPipe(_ fd: Int32) {
        var one: Int32 = 1
        _ = setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
    }

    /// Marks `fd` close-on-exec.
    static func setCloExec(_ fd: Int32) {
        let flags = fcntl(fd, F_GETFD)
        if flags >= 0 {
            _ = fcntl(fd, F_SETFD, flags | FD_CLOEXEC)
        }
    }

    /// Creates a connected Unix `SOCK_STREAM` socket pair (used in unit tests).
    static func makePair() throws -> (Int32, Int32) {
        var fds: [Int32] = [-1, -1]
        if socketpair(AF_UNIX, SOCK_STREAM, 0, &fds) != 0 {
            throw VesperVZError.syscallFailed("socketpair", errno)
        }
        setNoSigPipe(fds[0])
        setNoSigPipe(fds[1])
        setCloExec(fds[0])
        setCloExec(fds[1])
        return (fds[0], fds[1])
    }

    /// Binds and listens on a Unix domain stream socket at `path` with `0600` permissions.
    static func listenUnix(at path: String, backlog: Int32 = 64) throws -> Int32 {
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else {
            throw VesperVZError.syscallFailed("socket(AF_UNIX)", errno)
        }
        setNoSigPipe(fd)
        setCloExec(fd)

        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let maxPathLen = MemoryLayout.size(ofValue: addr.sun_path)
        let pathBytes = Array(path.utf8)
        guard pathBytes.count < maxPathLen else {
            close(fd)
            throw VesperVZError.invalidArgument("socket path too long (max \(maxPathLen - 1) bytes): \(path)")
        }
        addr.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            for (i, b) in pathBytes.enumerated() {
                raw[i] = b
            }
            raw[pathBytes.count] = 0
        }

        // Remove any stale socket file at `path`.
        _ = unlink(path)

        let bindResult = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sa in
                Darwin.bind(fd, sa, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        if bindResult != 0 {
            let err = errno
            close(fd)
            throw VesperVZError.syscallFailed("bind(\(path))", err)
        }
        _ = chmod(path, 0o600)

        if Darwin.listen(fd, backlog) != 0 {
            let err = errno
            close(fd)
            _ = unlink(path)
            throw VesperVZError.syscallFailed("listen(\(path))", err)
        }
        return fd
    }

    /// Connects to a Unix domain stream socket at `path` (used in unit tests).
    static func connectUnix(to path: String) throws -> Int32 {
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else {
            throw VesperVZError.syscallFailed("socket(AF_UNIX)", errno)
        }
        setNoSigPipe(fd)
        setCloExec(fd)

        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let maxPathLen = MemoryLayout.size(ofValue: addr.sun_path)
        let pathBytes = Array(path.utf8)
        guard pathBytes.count < maxPathLen else {
            close(fd)
            throw VesperVZError.invalidArgument("socket path too long: \(path)")
        }
        addr.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            for (i, b) in pathBytes.enumerated() {
                raw[i] = b
            }
            raw[pathBytes.count] = 0
        }

        let rc = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sa in
                Darwin.connect(fd, sa, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        if rc != 0 {
            let err = errno
            close(fd)
            throw VesperVZError.syscallFailed("connect(\(path))", err)
        }
        return fd
    }

    /// Writes all bytes of `data` to `sock`.
    static func writeAll(sock: Int32, data: Data) throws {
        try data.withUnsafeBytes { rawBuf in
            guard let base = rawBuf.baseAddress else { return }
            var offset = 0
            while offset < rawBuf.count {
                let n = Darwin.write(sock, base.advanced(by: offset), rawBuf.count - offset)
                if n > 0 {
                    offset += n
                } else if n < 0 && errno == EINTR {
                    continue
                } else {
                    throw VesperVZError.syscallFailed("write", n == 0 ? EPIPE : errno)
                }
            }
        }
    }

    /// Sends `data` (must be non-empty) together with `fdToSend` as an `SCM_RIGHTS`
    /// ancillary message on Unix socket `sock`. If `sendmsg` writes a prefix of `data`,
    /// writes the remaining tail bytes afterwards.
    static func sendWithFD(sock: Int32, data: Data, fdToSend: Int32) throws {
        guard !data.isEmpty else {
            throw VesperVZError.invalidArgument("sendWithFD requires non-empty payload")
        }
        let fdSize = MemoryLayout<Int32>.size
        let space = cmsgSpace(fdSize)
        let len = cmsgLen(fdSize)

        var sentCount = 0
        try data.withUnsafeBytes { rawBuf in
            guard let base = rawBuf.baseAddress else { return }
            var iov = iovec(
                iov_base: UnsafeMutableRawPointer(mutating: base),
                iov_len: rawBuf.count
            )
            var control = [UInt8](repeating: 0, count: space)
            try control.withUnsafeMutableBytes { ctrlRaw in
                guard let ctrlBase = ctrlRaw.baseAddress else {
                    throw VesperVZError.invalidArgument("empty control buffer")
                }
                var hdr = cmsghdr()
                hdr.cmsg_len = socklen_t(len)
                hdr.cmsg_level = SOL_SOCKET
                hdr.cmsg_type = SCM_RIGHTS
                memcpy(ctrlBase, &hdr, MemoryLayout<cmsghdr>.size)

                var rawFd = fdToSend
                memcpy(ctrlBase.advanced(by: cmsgHeaderAligned), &rawFd, fdSize)

                try withUnsafeMutablePointer(to: &iov) { iovPtr in
                    var msg = msghdr()
                    msg.msg_iov = iovPtr
                    msg.msg_iovlen = 1
                    msg.msg_control = ctrlBase
                    msg.msg_controllen = socklen_t(space)

                    while true {
                        let rc = Darwin.sendmsg(sock, &msg, 0)
                        if rc >= 0 {
                            sentCount = rc
                            break
                        }
                        if errno == EINTR {
                            continue
                        }
                        throw VesperVZError.syscallFailed("sendmsg(SCM_RIGHTS)", errno)
                    }
                }
            }
        }
        if sentCount < data.count {
            try writeAll(sock: sock, data: data.subdata(in: sentCount..<data.count))
        }
    }

    /// Receives up to `maxBytes` and any attached `SCM_RIGHTS` file descriptors from `sock`.
    static func recvWithFDs(sock: Int32, maxBytes: Int = 4096) throws -> (Data, [Int32]) {
        guard maxBytes > 0 else {
            throw VesperVZError.invalidArgument("maxBytes must be positive")
        }
        var buf = [UInt8](repeating: 0, count: maxBytes)
        var control = [UInt8](repeating: 0, count: 256)
        var receivedBytes = 0
        var receivedFDs: [Int32] = []

        try buf.withUnsafeMutableBytes { dataRaw in
            guard let dataBase = dataRaw.baseAddress else { return }
            try control.withUnsafeMutableBytes { ctrlRaw in
                guard let ctrlBase = ctrlRaw.baseAddress else { return }
                var iov = iovec(iov_base: dataBase, iov_len: maxBytes)
                var totalCtrl = 0
                try withUnsafeMutablePointer(to: &iov) { iovPtr in
                    var msg = msghdr()
                    msg.msg_iov = iovPtr
                    msg.msg_iovlen = 1
                    msg.msg_control = ctrlBase
                    msg.msg_controllen = socklen_t(ctrlRaw.count)

                    while true {
                        let rc = Darwin.recvmsg(sock, &msg, 0)
                        if rc >= 0 {
                            receivedBytes = rc
                            totalCtrl = Int(msg.msg_controllen)
                            break
                        }
                        if errno == EINTR {
                            continue
                        }
                        throw VesperVZError.syscallFailed("recvmsg", errno)
                    }
                }

                let hdrSize = MemoryLayout<cmsghdr>.size
                let fdSize = MemoryLayout<Int32>.size
                var offset = 0
                while offset + hdrSize <= totalCtrl {
                    var hdr = cmsghdr()
                    memcpy(&hdr, ctrlBase.advanced(by: offset), hdrSize)
                    let cmsgLenVal = Int(hdr.cmsg_len)
                    if cmsgLenVal < hdrSize || offset + cmsgLenVal > totalCtrl {
                        break
                    }
                    if hdr.cmsg_level == SOL_SOCKET && hdr.cmsg_type == SCM_RIGHTS && cmsgLenVal >= cmsgHeaderAligned {
                        let payloadLen = cmsgLenVal - cmsgHeaderAligned
                        let count = payloadLen / fdSize
                        let fdBase = ctrlBase.advanced(by: offset + cmsgHeaderAligned)
                        for i in 0..<count {
                            var rawFd: Int32 = -1
                            memcpy(&rawFd, fdBase.advanced(by: i * fdSize), fdSize)
                            if rawFd >= 0 {
                                setCloExec(rawFd)
                                setNoSigPipe(rawFd)
                                receivedFDs.append(rawFd)
                            }
                        }
                    }
                    let step = align32(cmsgLenVal)
                    if step == 0 {
                        break
                    }
                    offset += step
                }
            }
        }

        return (Data(buf.prefix(receivedBytes)), receivedFDs)
    }
}
