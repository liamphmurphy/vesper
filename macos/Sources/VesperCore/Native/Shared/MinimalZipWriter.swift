import Compression
import Foundation
import VesperClient

/// Compact ZIP writer backed by Rust (`domains::knowledge::panels::zip_writer`) for CRC-32 and
/// standard ZIP binary framing (Local File Header, Central Directory, EOCD), with optional Apple
/// `Compression` raw-DEFLATE acceleration. Used by native `.docx` and `.pptx` exporters.
public enum MinimalZipWriter {
    public struct Entry: Sendable, Equatable {
        public var path: String
        public var data: Data

        public init(path: String, data: Data) {
            self.path = path
            self.data = data
        }

        public init(path: String, utf8: String) {
            self.path = path
            self.data = Data(utf8.utf8)
        }
    }

    /// Builds a standard ZIP archive containing `entries` in order.
    public static func archive(_ entries: [Entry]) -> Data {
        let payload = entries.map { entry in
            let deflated = deflateRaw(entry.data)
            let useDeflate = deflated != nil && deflated!.count < entry.data.count
            return KlZipEntry(
                path: entry.path,
                raw: entry.data,
                deflated: useDeflate ? deflated : nil
            )
        }
        return klZipArchive(entries: payload)
    }

    /// Standard IEEE 802.3 CRC-32.
    public static func crc32(_ data: Data) -> UInt32 {
        klZipCrc32(data: data)
    }

    private static func deflateRaw(_ data: Data) -> Data? {
        guard !data.isEmpty else { return Data() }
        let capacity = max(64, data.count + 64)
        var dst = Data(count: capacity)
        let written: Int = data.withUnsafeBytes { srcPtr in
            dst.withUnsafeMutableBytes { dstPtr in
                guard let s = srcPtr.baseAddress?.assumingMemoryBound(to: UInt8.self),
                      let d = dstPtr.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                    return 0
                }
                return compression_encode_buffer(d, capacity, s, data.count, nil, COMPRESSION_ZLIB)
            }
        }
        guard written > 0 else { return nil }
        dst.count = written
        return dst
    }
}
