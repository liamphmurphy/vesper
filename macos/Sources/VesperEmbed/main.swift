import Foundation
import NaturalLanguage

private struct EmbedRequest: Decodable {
    let texts: [String]
}

private struct EmbedResponse: Encodable {
    let model: String
    let dim: Int
    let vectors: [[Float]]?
    let error: String?
}

@main
struct VesperEmbedCLI {
    static func main() {
        let args = CommandLine.arguments
        if args.contains("--help") || args.contains("-h") {
            print("Usage: vesper-embed --serve (reads JSONL {\"texts\":[...]} on stdin, writes normalized Apple NaturalLanguage sentence vectors on stdout)")
            return
        }

        guard let sentenceEmbedding = NLEmbedding.sentenceEmbedding(for: .english) else {
            writeJSON(EmbedResponse(model: "apple-nl-en-v1", dim: 0, vectors: nil, error: "NLEmbedding.sentenceEmbedding unavailable"))
            exit(1)
        }
        let wordEmbedding = NLEmbedding.wordEmbedding(for: .english)
        let dim = sentenceEmbedding.dimension
        let modelName = "apple-nl-en-v1"

        func embed(_ text: String) -> [Float] {
            let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else { return Array(repeating: 0, count: dim) }
            if let vec = sentenceEmbedding.vector(for: trimmed), vec.count == dim {
                return normalize(vec.map { Float($0) })
            }
            // Fallback for short/technical tokens: average word embeddings if dimensions match.
            if let wordEmbedding, wordEmbedding.dimension == dim {
                let words = trimmed.lowercased().split { !$0.isLetter && !$0.isNumber }.map(String.init)
                var acc = Array(repeating: Float(0), count: dim)
                var count = 0
                for w in words {
                    if let wv = wordEmbedding.vector(for: w), wv.count == dim {
                        for i in 0..<dim { acc[i] += Float(wv[i]) }
                        count += 1
                    }
                }
                if count > 0 { return normalize(acc) }
            }
            return Array(repeating: 0, count: dim)
        }

        let decoder = JSONDecoder()
        while let line = readLine(strippingNewline: true) {
            if line.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { continue }
            guard let data = line.data(using: .utf8),
                  let req = try? decoder.decode(EmbedRequest.self, from: data) else {
                writeJSON(EmbedResponse(model: modelName, dim: dim, vectors: nil, error: "invalid JSON request"))
                continue
            }
            let vectors = req.texts.map(embed)
            writeJSON(EmbedResponse(model: modelName, dim: dim, vectors: vectors, error: nil))
        }
    }

    private static func normalize(_ v: [Float]) -> [Float] {
        var sum: Float = 0
        for x in v { sum += x * x }
        guard sum > 0 else { return v }
        let inv = 1.0 / sqrt(sum)
        return v.map { $0 * inv }
    }

    private static func writeJSON<T: Encodable>(_ value: T) {
        let encoder = JSONEncoder()
        if let data = try? encoder.encode(value), let str = String(data: data, encoding: .utf8) {
            print(str)
            fflush(stdout)
        }
    }
}
