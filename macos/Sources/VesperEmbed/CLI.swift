import Foundation
import NaturalLanguage

struct EmbedCLIOptions: Equatable, Sendable {
    var serve: Bool = false
    var info: Bool = false
    var help: Bool = false
    var modelDir: String?
    var modelID: String?
    var queryPrefix: String?

    static func parse(_ args: [String], env: [String: String] = ProcessInfo.processInfo.environment) -> EmbedCLIOptions {
        var opts = EmbedCLIOptions()
        opts.modelDir = nonEmpty(env["VESPER_EMBED_MODEL_DIR"])
        opts.modelID = nonEmpty(env["VESPER_EMBED_MODEL_ID"])
        if let qp = env["VESPER_EMBED_QUERY_PREFIX"] {
            opts.queryPrefix = qp
        }

        var i = 0
        while i < args.count {
            let a = args[i]
            switch a {
            case "--help", "-h":
                opts.help = true
            case "--serve":
                opts.serve = true
            case "--info":
                opts.info = true
            case "--model-dir":
                if i + 1 < args.count {
                    opts.modelDir = nonEmpty(args[i + 1])
                    i += 1
                }
            case "--model-id":
                if i + 1 < args.count {
                    opts.modelID = nonEmpty(args[i + 1])
                    i += 1
                }
            case "--query-prefix":
                if i + 1 < args.count {
                    opts.queryPrefix = args[i + 1]
                    i += 1
                }
            default:
                break
            }
            i += 1
        }
        return opts
    }

    private static func nonEmpty(_ s: String?) -> String? {
        guard let trimmed = s?.trimmingCharacters(in: .whitespacesAndNewlines), !trimmed.isEmpty else {
            return nil
        }
        return trimmed
    }
}

private struct EmbedRequest: Decodable {
    let texts: [String]
    let inputType: String?

    enum CodingKeys: String, CodingKey {
        case texts
        case inputType = "input_type"
    }
}

private struct EmbedResponse: Encodable {
    let model: String
    let dim: Int
    let vectors: [[Float]]?
    let error: String?
}

private struct EmbedInfoResponse: Encodable {
    let model: String
    let dim: Int
    let backend: String
}

private protocol EmbeddingBackend {
    var modelName: String { get }
    var dimension: Int { get }
    var backendName: String { get }
    func embedBatch(_ texts: [String], isQuery: Bool) -> [[Float]]
}

private final class BertEmbeddingBackend: EmbeddingBackend {
    private let encoder: BertEncoder
    var modelName: String { encoder.modelName }
    var dimension: Int { encoder.dimension }
    var backendName: String { "bert-accelerate" }

    init(encoder: BertEncoder) {
        self.encoder = encoder
    }

    func embedBatch(_ texts: [String], isQuery: Bool) -> [[Float]] {
        encoder.embedBatch(texts, isQuery: isQuery)
    }
}

private final class AppleNLBackend: EmbeddingBackend {
    let modelName = "apple-nl-en-v1"
    let dimension: Int
    let backendName = "apple-nl"
    private let sentenceEmbedding: NLEmbedding
    private let wordEmbedding: NLEmbedding?

    init?() {
        guard let sentence = NLEmbedding.sentenceEmbedding(for: .english) else {
            return nil
        }
        self.sentenceEmbedding = sentence
        self.wordEmbedding = NLEmbedding.wordEmbedding(for: .english)
        self.dimension = sentence.dimension
    }

    func embedBatch(_ texts: [String], isQuery: Bool) -> [[Float]] {
        texts.map(embedOne)
    }

    private func embedOne(_ text: String) -> [Float] {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return Array(repeating: 0, count: dimension) }
        if let vec = sentenceEmbedding.vector(for: trimmed), vec.count == dimension {
            return normalize(vec.map { Float($0) })
        }
        if let wordEmbedding, wordEmbedding.dimension == dimension {
            let words = trimmed.lowercased().split { !$0.isLetter && !$0.isNumber }.map(String.init)
            var acc = Array(repeating: Float(0), count: dimension)
            var count = 0
            for w in words {
                if let wv = wordEmbedding.vector(for: w), wv.count == dimension {
                    for i in 0..<dimension { acc[i] += Float(wv[i]) }
                    count += 1
                }
            }
            if count > 0 { return normalize(acc) }
        }
        return Array(repeating: 0, count: dimension)
    }

    private func normalize(_ v: [Float]) -> [Float] {
        var sum: Float = 0
        for x in v { sum += x * x }
        guard sum > 0 else { return v }
        let inv = 1.0 / sqrt(sum)
        return v.map { $0 * inv }
    }
}

@main
struct VesperEmbedCLI {
    static func main() {
        let opts = EmbedCLIOptions.parse(Array(CommandLine.arguments.dropFirst()))
        if opts.help {
            print("Usage: vesper-embed --serve [--model-dir <dir>] [--model-id <name>] [--query-prefix <prefix>]")
            print("Reads JSONL {\"texts\":[...], \"input_type\":\"document\"|\"query\"} on stdin and writes normalized vectors on stdout.")
            return
        }

        let backend: any EmbeddingBackend
        if let modelDirPath = opts.modelDir {
            let dirURL = URL(fileURLWithPath: modelDirPath, isDirectory: true)
            let modelName = opts.modelID ?? dirURL.lastPathComponent
            do {
                let encoder = try BertEncoder(modelDir: dirURL, modelName: modelName, queryPrefix: opts.queryPrefix)
                backend = BertEmbeddingBackend(encoder: encoder)
            } catch {
                writeJSON(EmbedResponse(model: modelName, dim: 0, vectors: nil, error: "failed to load neural model at \(modelDirPath): \(error.localizedDescription)"))
                exit(1)
            }
        } else if let appleNL = AppleNLBackend() {
            backend = appleNL
        } else {
            writeJSON(EmbedResponse(model: "apple-nl-en-v1", dim: 0, vectors: nil, error: "NLEmbedding.sentenceEmbedding unavailable and no --model-dir configured"))
            exit(1)
        }

        if opts.info {
            writeJSON(EmbedInfoResponse(model: backend.modelName, dim: backend.dimension, backend: backend.backendName))
            return
        }

        let decoder = JSONDecoder()
        while let line = readLine(strippingNewline: true) {
            if line.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { continue }
            guard let data = line.data(using: .utf8),
                  let req = try? decoder.decode(EmbedRequest.self, from: data) else {
                writeJSON(EmbedResponse(model: backend.modelName, dim: backend.dimension, vectors: nil, error: "invalid JSON request"))
                continue
            }
            let isQuery = req.inputType?.lowercased() == "query"
            let vectors = backend.embedBatch(req.texts, isQuery: isQuery)
            writeJSON(EmbedResponse(model: backend.modelName, dim: backend.dimension, vectors: vectors, error: nil))
        }
    }

    private static func writeJSON<T: Encodable>(_ value: T) {
        let encoder = JSONEncoder()
        if let data = try? encoder.encode(value), let str = String(data: data, encoding: .utf8) {
            print(str)
            fflush(stdout)
        }
    }
}
