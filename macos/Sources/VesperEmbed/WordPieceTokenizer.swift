import Foundation

/// Pure-Swift BERT WordPiece tokenizer compatible with HuggingFace `BertTokenizer`
/// (`do_lower_case: true`, `tokenize_chinese_chars: true`, standard `vocab.txt`).
struct WordPieceTokenizer: Sendable {
    private let vocab: [String: Int32]
    let unkID: Int32
    let clsID: Int32
    let sepID: Int32
    let padID: Int32
    let maxLength: Int

    init(vocabURL: URL, maxLength: Int = 512) throws {
        let raw = try String(contentsOf: vocabURL, encoding: .utf8)
        self.init(vocabText: raw, maxLength: maxLength)
    }

    init(vocabText: String, maxLength: Int = 512) {
        var map: [String: Int32] = [:]
        var idx: Int32 = 0
        vocabText.enumerateLines { line, _ in
            map[line] = idx
            idx += 1
        }
        self.vocab = map
        self.padID = map["[PAD]"] ?? 0
        self.unkID = map["[UNK]"] ?? 100
        self.clsID = map["[CLS]"] ?? 101
        self.sepID = map["[SEP]"] ?? 102
        self.maxLength = max(3, maxLength)
    }

    var vocabSize: Int { vocab.count }

    /// Encodes `text` as `[CLS] + wordpiece_ids + [SEP]`, truncated to `maxLength`.
    func encode(_ text: String, maxLength overrideMax: Int? = nil) -> [Int32] {
        let limit = max(3, min(overrideMax ?? maxLength, maxLength))
        let maxPieces = limit - 2
        var ids: [Int32] = []
        ids.reserveCapacity(min(limit, 128))
        ids.append(clsID)

        let basicTokens = basicTokenize(text)
        outer: for token in basicTokens {
            for pieceID in wordPieceTokenize(token) {
                if ids.count - 1 >= maxPieces {
                    break outer
                }
                ids.append(pieceID)
            }
        }
        ids.append(sepID)
        return ids
    }

    private func basicTokenize(_ text: String) -> [String] {
        // 1. Clean control chars, normalize whitespace, and pad CJK ideographs.
        var cleaned = String()
        cleaned.reserveCapacity(text.utf8.count)
        for scalar in text.unicodeScalars {
            let v = scalar.value
            if v == 0 || v == 0xFFFD || isControl(scalar) {
                continue
            }
            if isWhitespace(scalar) {
                cleaned.append(" ")
            } else if isChineseChar(v) {
                cleaned.append(" ")
                cleaned.unicodeScalars.append(scalar)
                cleaned.append(" ")
            } else {
                cleaned.unicodeScalars.append(scalar)
            }
        }

        // 2. Whitespace split -> lowercase -> strip NFD accents -> split punctuation.
        var out: [String] = []
        for rawWord in cleaned.split(separator: " ", omittingEmptySubsequences: true) {
            let lowered = rawWord.lowercased()
            let stripped = stripAccents(lowered)
            splitOnPunctuation(stripped, into: &out)
        }
        return out
    }

    private func wordPieceTokenize(_ token: String) -> [Int32] {
        let chars = Array(token)
        if chars.isEmpty { return [] }
        if chars.count > 200 { return [unkID] }

        var output: [Int32] = []
        var start = 0
        while start < chars.count {
            var end = chars.count
            var matchedID: Int32?
            while start < end {
                let slice = String(chars[start..<end])
                let candidate = start > 0 ? "##" + slice : slice
                if let id = vocab[candidate] {
                    matchedID = id
                    break
                }
                end -= 1
            }
            guard let id = matchedID else {
                return [unkID]
            }
            output.append(id)
            start = end
        }
        return output
    }

    private func stripAccents(_ s: String) -> String {
        // Fast path for pure ASCII (most English text and code identifiers).
        if s.utf8.allSatisfy({ $0 < 0x80 }) {
            return s
        }
        var out = String()
        out.reserveCapacity(s.utf8.count)
        for scalar in s.decomposedStringWithCanonicalMapping.unicodeScalars {
            if scalar.properties.generalCategory != .nonspacingMark {
                out.unicodeScalars.append(scalar)
            }
        }
        return out
    }

    private func splitOnPunctuation(_ token: String, into out: inout [String]) {
        var current = String()
        for scalar in token.unicodeScalars {
            if isPunctuation(scalar) {
                if !current.isEmpty {
                    out.append(current)
                    current.removeAll(keepingCapacity: true)
                }
                out.append(String(scalar))
            } else {
                current.unicodeScalars.append(scalar)
            }
        }
        if !current.isEmpty {
            out.append(current)
        }
    }

    private func isWhitespace(_ scalar: Unicode.Scalar) -> Bool {
        switch scalar.value {
        case 0x20, 0x09, 0x0A, 0x0D:
            return true
        default:
            return scalar.properties.generalCategory == .spaceSeparator
        }
    }

    private func isControl(_ scalar: Unicode.Scalar) -> Bool {
        switch scalar.value {
        case 0x09, 0x0A, 0x0D:
            return false
        default:
            let cat = scalar.properties.generalCategory
            return cat == .control || cat == .format
        }
    }

    private func isPunctuation(_ scalar: Unicode.Scalar) -> Bool {
        let v = scalar.value
        if (v >= 33 && v <= 47) || (v >= 58 && v <= 64) || (v >= 91 && v <= 96) || (v >= 123 && v <= 126) {
            return true
        }
        switch scalar.properties.generalCategory {
        case .connectorPunctuation, .dashPunctuation, .openPunctuation, .closePunctuation,
             .initialPunctuation, .finalPunctuation, .otherPunctuation:
            return true
        default:
            return false
        }
    }

    private func isChineseChar(_ cp: UInt32) -> Bool {
        (cp >= 0x4E00 && cp <= 0x9FFF) ||
        (cp >= 0x3400 && cp <= 0x4DBF) ||
        (cp >= 0x20000 && cp <= 0x2A6DF) ||
        (cp >= 0x2A700 && cp <= 0x2B73F) ||
        (cp >= 0x2B740 && cp <= 0x2B81F) ||
        (cp >= 0x2B820 && cp <= 0x2CEAF) ||
        (cp >= 0xF900 && cp <= 0xFAFF) ||
        (cp >= 0x2F800 && cp <= 0x2FA1F)
    }
}
