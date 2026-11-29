import Darwin
import Foundation

enum SafeTensorsError: Error, LocalizedError {
    case openFailed(String)
    case invalidHeader(String)
    case tensorNotFound(String)
    case unsupportedDType(String, String)
    case shapeMismatch(String, expected: [Int], got: [Int])

    var errorDescription: String? {
        switch self {
        case .openFailed(let msg): return "safetensors open failed: \(msg)"
        case .invalidHeader(let msg): return "invalid safetensors header: \(msg)"
        case .tensorNotFound(let name): return "missing tensor: \(name)"
        case .unsupportedDType(let name, let dt): return "unsupported dtype \(dt) for tensor \(name)"
        case .shapeMismatch(let name, let exp, let got):
            return "shape mismatch for \(name): expected \(exp), got \(got)"
        }
    }
}

struct SafeTensorMeta: Sendable {
    let name: String
    let dtype: String
    let shape: [Int]
    let byteOffset: Int
    let byteLength: Int

    var elementCount: Int {
        shape.reduce(1, *)
    }
}

/// Read-only memory-mapped HuggingFace `.safetensors` reader.
/// Zero-copy for 4-byte-aligned `F32` tensors; converts `F16`/`BF16` or unaligned
/// tensors into owned `Float` buffers on demand.
final class SafeTensorsFile {
    private let basePtr: UnsafeRawPointer
    private let fileSize: Int
    let tensors: [String: SafeTensorMeta]
    private var ownedBuffers: [String: [Float]] = [:]

    init(url: URL) throws {
        let fd = open(url.path, O_RDONLY)
        guard fd >= 0 else {
            throw SafeTensorsError.openFailed(String(cString: strerror(errno)))
        }
        defer { close(fd) }

        var st = stat()
        guard fstat(fd, &st) == 0 else {
            throw SafeTensorsError.openFailed(String(cString: strerror(errno)))
        }
        let size = Int(st.st_size)
        guard size >= 8 else {
            throw SafeTensorsError.invalidHeader("file too small (\(size) bytes)")
        }

        let mapped = mmap(nil, size, PROT_READ, MAP_PRIVATE, fd, 0)
        guard mapped != MAP_FAILED, let rawPtr = mapped else {
            throw SafeTensorsError.openFailed("mmap failed: \(String(cString: strerror(errno)))")
        }

        let base = UnsafeRawPointer(rawPtr)
        var headerLenLE: UInt64 = 0
        withUnsafeMutableBytes(of: &headerLenLE) { dst in
            dst.copyMemory(from: UnsafeRawBufferPointer(start: base, count: 8))
        }
        let headerLen = Int(UInt64(littleEndian: headerLenLE))
        guard headerLen > 0, headerLen <= 64 * 1024 * 1024, 8 + headerLen <= size else {
            munmap(rawPtr, size)
            throw SafeTensorsError.invalidHeader("header length \(headerLen) out of bounds for size \(size)")
        }

        let headerData = Data(bytesNoCopy: UnsafeMutableRawPointer(mutating: base.advanced(by: 8)),
                              count: headerLen,
                              deallocator: .none)
        let jsonObj: Any
        do {
            jsonObj = try JSONSerialization.jsonObject(with: headerData)
        } catch {
            munmap(rawPtr, size)
            throw SafeTensorsError.invalidHeader("JSON parse error: \(error.localizedDescription)")
        }
        guard let dict = jsonObj as? [String: Any] else {
            munmap(rawPtr, size)
            throw SafeTensorsError.invalidHeader("root header is not a JSON object")
        }

        let dataStart = 8 + headerLen
        var parsed: [String: SafeTensorMeta] = [:]
        parsed.reserveCapacity(dict.count)
        for (name, val) in dict {
            if name == "__metadata__" { continue }
            guard let entry = val as? [String: Any],
                  let dtype = entry["dtype"] as? String,
                  let shapeNums = entry["shape"] as? [NSNumber],
                  let offsets = entry["data_offsets"] as? [NSNumber],
                  offsets.count == 2 else {
                munmap(rawPtr, size)
                throw SafeTensorsError.invalidHeader("malformed entry for \(name)")
            }
            let shape = shapeNums.map { $0.intValue }
            guard shape.allSatisfy({ $0 >= 0 }) else {
                munmap(rawPtr, size)
                throw SafeTensorsError.invalidHeader("negative shape dimension for \(name)")
            }
            let start = offsets[0].intValue
            let end = offsets[1].intValue
            guard start >= 0, end >= start, dataStart + end <= size else {
                munmap(rawPtr, size)
                throw SafeTensorsError.invalidHeader("offsets [\(start), \(end)] out of bounds for \(name)")
            }
            parsed[name] = SafeTensorMeta(
                name: name,
                dtype: dtype,
                shape: shape,
                byteOffset: dataStart + start,
                byteLength: end - start
            )
        }

        self.basePtr = base
        self.fileSize = size
        self.tensors = parsed
    }

    deinit {
        munmap(UnsafeMutableRawPointer(mutating: basePtr), fileSize)
    }

    /// Returns a contiguous pointer to `Float` weights for `name`, validating `expectedShape` if given.
    /// Pointer remains valid for the lifetime of this `SafeTensorsFile`.
    func floatPointer(named name: String, expectedShape: [Int]? = nil) throws -> UnsafePointer<Float> {
        guard let meta = tensors[name] else {
            throw SafeTensorsError.tensorNotFound(name)
        }
        if let expectedShape, meta.shape != expectedShape {
            throw SafeTensorsError.shapeMismatch(name, expected: expectedShape, got: meta.shape)
        }
        let count = meta.elementCount
        let ptr = basePtr.advanced(by: meta.byteOffset)

        switch meta.dtype {
        case "F32":
            guard meta.byteLength == count * MemoryLayout<Float>.size else {
                throw SafeTensorsError.invalidHeader("F32 byte length mismatch for \(name)")
            }
            if Int(bitPattern: ptr) % MemoryLayout<Float>.alignment == 0 {
                return ptr.assumingMemoryBound(to: Float.self)
            }
            if let existing = ownedBuffers[name] {
                return existing.withUnsafeBufferPointer { $0.baseAddress! }
            }
            var buf = [Float](repeating: 0, count: count)
            buf.withUnsafeMutableBytes { dst in
                dst.copyMemory(from: UnsafeRawBufferPointer(start: ptr, count: meta.byteLength))
            }
            ownedBuffers[name] = buf
            return ownedBuffers[name]!.withUnsafeBufferPointer { $0.baseAddress! }

        case "F16":
            guard meta.byteLength == count * 2 else {
                throw SafeTensorsError.invalidHeader("F16 byte length mismatch for \(name)")
            }
            if let existing = ownedBuffers[name] {
                return existing.withUnsafeBufferPointer { $0.baseAddress! }
            }
            var buf = [Float](repeating: 0, count: count)
            let bytes = UnsafeRawBufferPointer(start: ptr, count: meta.byteLength)
            for i in 0..<count {
                let lo = UInt16(bytes[i * 2])
                let hi = UInt16(bytes[i * 2 + 1])
                buf[i] = Float(Float16(bitPattern: lo | (hi << 8)))
            }
            ownedBuffers[name] = buf
            return ownedBuffers[name]!.withUnsafeBufferPointer { $0.baseAddress! }

        case "BF16":
            guard meta.byteLength == count * 2 else {
                throw SafeTensorsError.invalidHeader("BF16 byte length mismatch for \(name)")
            }
            if let existing = ownedBuffers[name] {
                return existing.withUnsafeBufferPointer { $0.baseAddress! }
            }
            var buf = [Float](repeating: 0, count: count)
            let bytes = UnsafeRawBufferPointer(start: ptr, count: meta.byteLength)
            for i in 0..<count {
                let lo = UInt32(bytes[i * 2])
                let hi = UInt32(bytes[i * 2 + 1])
                let bits = (lo | (hi << 8)) << 16
                buf[i] = Float(bitPattern: bits)
            }
            ownedBuffers[name] = buf
            return ownedBuffers[name]!.withUnsafeBufferPointer { $0.baseAddress! }

        default:
            throw SafeTensorsError.unsupportedDType(name, meta.dtype)
        }
    }
}
