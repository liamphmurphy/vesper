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

    private struct ZipEntryPayload: Encodable {
        let path: String
        let dataBase64: String
        let deflatedBase64: String?
    }

    private struct ZipArchiveRequest: Encodable {
        let entries: [ZipEntryPayload]
    }

    private struct ZipArchiveResponse: Decodable {
        let archiveBase64: String
    }

    private struct Crc32Request: Encodable {
        let dataBase64: String
    }

    private struct Crc32Response: Decodable {
        let crc32: UInt32
    }

    /// Builds a standard ZIP archive containing `entries` in order.
    public static func archive(_ entries: [Entry]) -> Data {
        let payload = entries.map { entry in
            let deflated = deflateRaw(entry.data)
            let useDeflate = deflated != nil && deflated!.count < entry.data.count
            return ZipEntryPayload(
                path: entry.path,
                dataBase64: entry.data.base64EncodedString(),
                deflatedBase64: useDeflate ? deflated!.base64EncodedString() : nil
            )
        }
        let json = knPanelsCall(
            op: "zip.archive",
            inputJson: RustBridge.encode(ZipArchiveRequest(entries: payload))
        )
        if let res = RustBridge.decode(ZipArchiveResponse.self, from: json),
           let data = Data(base64Encoded: res.archiveBase64) {
            return data
        }
        return Data()
    }

    /// Standard IEEE 802.3 CRC-32.
    public static func crc32(_ data: Data) -> UInt32 {
        let json = knPanelsCall(
            op: "zip.crc32",
            inputJson: RustBridge.encode(Crc32Request(dataBase64: data.base64EncodedString()))
        )
        return RustBridge.decode(Crc32Response.self, from: json)?.crc32 ?? 0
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
