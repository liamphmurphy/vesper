import Foundation
import Testing
@testable import VesperEmbed

@Suite("VesperEmbed unit tests")
struct VesperEmbedTests {
    @Test("WordPieceTokenizer handles casing, accents, punctuation, CJK, subwords, and truncation")
    func wordPieceTokenization() {
        let vocab = [
            "[PAD]", "[UNK]", "[CLS]", "[SEP]",
            "cafe", "pg", "_", "stat", "web", "##auth", "##n",
            "hello", ",", "world", "!", "中", "文"
        ].joined(separator: "\n")
        let tok = WordPieceTokenizer(vocabText: vocab, maxLength: 8)

        // Lowercasing + NFD accent stripping + punctuation splitting
        let ids1 = tok.encode("Café, HELLO world!")
        #expect(ids1 == [2, 4, 12, 11, 13, 14, 3])

        // Identifier underscore splitting + ## subword greedy matching
        let ids2 = tok.encode("pg_stat WebAuthn")
        #expect(ids2 == [2, 5, 6, 7, 8, 9, 10, 3])

        // CJK character splitting + unknown word fallback to [UNK]
        let ids3 = tok.encode("中文 unknownword")
        #expect(ids3 == [2, 15, 16, 1, 3])

        // Max length truncation preserves [CLS] and [SEP]
        let ids4 = tok.encode("hello hello hello hello hello hello hello hello", maxLength: 6)
        #expect(ids4 == [2, 11, 11, 11, 11, 3])
    }

    @Test("SafeTensorsFile loads F32, F16, and BF16 tensors accurately")
    func safeTensorsDTypes() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("vesper-st-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let f32Vals: [Float] = [1.25, -0.5, 3.0, 0.125]
        let f16Vals: [Float16] = [Float16(0.5), Float16(-2.0)]
        let bf16Src: [Float] = [1.5, -4.0]
        var bf16Bytes = Data()
        for f in bf16Src {
            let bits = f.bitPattern >> 16
            var u16 = UInt16(bits).littleEndian
            bf16Bytes.append(Data(bytes: &u16, count: 2))
        }

        let f32Data = f32Vals.withUnsafeBufferPointer { Data(buffer: $0) }
        let f16Data = f16Vals.withUnsafeBufferPointer { Data(buffer: $0) }

        let header: [String: Any] = [
            "t_f32": ["dtype": "F32", "shape": [2, 2], "data_offsets": [0, f32Data.count]],
            "t_f16": ["dtype": "F16", "shape": [2], "data_offsets": [f32Data.count, f32Data.count + f16Data.count]],
            "t_bf16": ["dtype": "BF16", "shape": [2], "data_offsets": [f32Data.count + f16Data.count, f32Data.count + f16Data.count + bf16Bytes.count]],
        ]
        var payload = Data()
        let hdrData = try JSONSerialization.data(withJSONObject: header)
        var hlen = UInt64(hdrData.count).littleEndian
        payload.append(Data(bytes: &hlen, count: 8))
        payload.append(hdrData)
        payload.append(f32Data)
        payload.append(f16Data)
        payload.append(bf16Bytes)

        let url = dir.appendingPathComponent("test.safetensors")
        try payload.write(to: url)

        let st = try SafeTensorsFile(url: url)
        let p32 = try st.floatPointer(named: "t_f32", expectedShape: [2, 2])
        for i in 0..<4 { #expect(abs(p32[i] - f32Vals[i]) < 1e-6) }

        let p16 = try st.floatPointer(named: "t_f16", expectedShape: [2])
        #expect(abs(p16[0] - 0.5) < 1e-3)
        #expect(abs(p16[1] - (-2.0)) < 1e-3)

        let pbf = try st.floatPointer(named: "t_bf16", expectedShape: [2])
        #expect(abs(pbf[0] - 1.5) < 1e-2)
        #expect(abs(pbf[1] - (-4.0)) < 1e-2)

        // Malformed negative shape dimension must fail safely on open.
        let badHdr: [String: Any] = [
            "bad": ["dtype": "F32", "shape": [-1, 2], "data_offsets": [0, 0]]
        ]
        let badHdrData = try JSONSerialization.data(withJSONObject: badHdr)
        var badPayload = Data()
        var badLen = UInt64(badHdrData.count).littleEndian
        badPayload.append(Data(bytes: &badLen, count: 8))
        badPayload.append(badHdrData)
        let badURL = dir.appendingPathComponent("bad.safetensors")
        try badPayload.write(to: badURL)
        #expect(throws: SafeTensorsError.self) {
            _ = try SafeTensorsFile(url: badURL)
        }
    }

    @Test("BertEncoder forward pass matches independent reference math and applies asymmetric query prefix")
    func bertEncoderForwardParity() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("vesper-bert-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let V = 12, H = 8, L = 2, heads = 2, I = 16, P = 16, T = 2
        let eps: Float = 1e-12

        // Write config.json
        let cfgJSON = """
        {
          "vocab_size": \(V),
          "hidden_size": \(H),
          "num_hidden_layers": \(L),
          "num_attention_heads": \(heads),
          "intermediate_size": \(I),
          "max_position_embeddings": \(P),
          "type_vocab_size": \(T),
          "layer_norm_eps": \(eps)
        }
        """
        try cfgJSON.write(to: dir.appendingPathComponent("config.json"), atomically: true, encoding: .utf8)

        // Write vocab.txt
        let vocab = [
            "[PAD]", "[UNK]", "[CLS]", "[SEP]",
            "query", ":", "postgres", "wal", "oauth", "passkey", "cat", "novel"
        ].joined(separator: "\n")
        try vocab.write(to: dir.appendingPathComponent("vocab.txt"), atomically: true, encoding: .utf8)

        // Deterministic pseudo-random weight generator (small values for numerical stability).
        var rngState: UInt64 = 0x123456789ABCDEF0
        func nextWeight(_ count: Int, scale: Float = 0.25) -> [Float] {
            var arr = [Float](repeating: 0, count: count)
            for i in 0..<count {
                rngState = rngState &* 6364136223846793005 &+ 1442695040888963407
                let u = Float((rngState >> 33) & 0x7FFFFFFF) / Float(0x7FFFFFFF)
                arr[i] = (u * 2.0 - 1.0) * scale
            }
            return arr
        }
        func ones(_ count: Int) -> [Float] { Array(repeating: 1.0, count: count) }
        func zeros(_ count: Int) -> [Float] { Array(repeating: 0.0, count: count) }

        var namedTensors: [(String, [Int], [Float])] = [
            ("embeddings.word_embeddings.weight", [V, H], nextWeight(V * H, scale: 0.5)),
            ("embeddings.position_embeddings.weight", [P, H], nextWeight(P * H, scale: 0.2)),
            ("embeddings.token_type_embeddings.weight", [T, H], nextWeight(T * H, scale: 0.1)),
            ("embeddings.LayerNorm.weight", [H], ones(H)),
            ("embeddings.LayerNorm.bias", [H], zeros(H)),
        ]
        for l in 0..<L {
            let p = "encoder.layer.\(l)"
            namedTensors += [
                ("\(p).attention.self.query.weight", [H, H], nextWeight(H * H)),
                ("\(p).attention.self.query.bias", [H], nextWeight(H, scale: 0.05)),
                ("\(p).attention.self.key.weight", [H, H], nextWeight(H * H)),
                ("\(p).attention.self.key.bias", [H], nextWeight(H, scale: 0.05)),
                ("\(p).attention.self.value.weight", [H, H], nextWeight(H * H)),
                ("\(p).attention.self.value.bias", [H], nextWeight(H, scale: 0.05)),
                ("\(p).attention.output.dense.weight", [H, H], nextWeight(H * H)),
                ("\(p).attention.output.dense.bias", [H], nextWeight(H, scale: 0.05)),
                ("\(p).attention.output.LayerNorm.weight", [H], ones(H)),
                ("\(p).attention.output.LayerNorm.bias", [H], zeros(H)),
                ("\(p).intermediate.dense.weight", [I, H], nextWeight(I * H)),
                ("\(p).intermediate.dense.bias", [I], nextWeight(I, scale: 0.05)),
                ("\(p).output.dense.weight", [H, I], nextWeight(H * I)),
                ("\(p).output.dense.bias", [H], nextWeight(H, scale: 0.05)),
                ("\(p).output.LayerNorm.weight", [H], ones(H)),
                ("\(p).output.LayerNorm.bias", [H], zeros(H)),
            ]
        }

        // Serialize safetensors
        var header: [String: Any] = [:]
        var blob = Data()
        var byName: [String: [Float]] = [:]
        for (name, shape, vals) in namedTensors {
            byName[name] = vals
            let start = blob.count
            vals.withUnsafeBufferPointer { blob.append(Data(buffer: $0)) }
            let end = blob.count
            header[name] = ["dtype": "F32", "shape": shape, "data_offsets": [start, end]]
        }
        let hdrData = try JSONSerialization.data(withJSONObject: header)
        var fileData = Data()
        var hlen = UInt64(hdrData.count).littleEndian
        fileData.append(Data(bytes: &hlen, count: 8))
        fileData.append(hdrData)
        fileData.append(blob)
        try fileData.write(to: dir.appendingPathComponent("model.safetensors"))

        let enc = try BertEncoder(modelDir: dir, modelName: "tiny-bert-test", queryPrefix: "query: ")
        let docVec = enc.embed("postgres wal", isQuery: false)
        let queryVec = enc.embed("postgres wal", isQuery: true)

        // Verify unit norm
        let docNorm = sqrt(docVec.reduce(0) { $0 + $1 * $1 })
        let queryNorm = sqrt(queryVec.reduce(0) { $0 + $1 * $1 })
        #expect(abs(docNorm - 1.0) < 1e-5)
        #expect(abs(queryNorm - 1.0) < 1e-5)

        // Query prefix must change the resulting vector (asymmetric encoding)
        let dotDocQuery = zip(docVec, queryVec).reduce(0) { $0 + $1.0 * $1.1 }
        #expect(dotDocQuery < 0.999)

        // Verify exact numerical match against naive scalar reference BERT forward pass for tokenIDs [2, 6, 7, 3]
        let refVec = naiveReferenceBertCLS(
            tokenIDs: [2, 6, 7, 3],
            weights: byName,
            H: H, I: I, L: L, heads: heads, eps: eps
        )
        for i in 0..<H {
            #expect(abs(docVec[i] - refVec[i]) < 1e-5, "dim \(i): got \(docVec[i]), want \(refVec[i])")
        }

        // Direct forwardCLS call exceeding maxPositionEmbeddings must clamp safely instead of overreading.
        let overlong = [Int32](repeating: 6, count: P + 8)
        let clampedA = enc.forwardCLS(tokenIDs: overlong)
        let clampedB = enc.forwardCLS(tokenIDs: Array(overlong.prefix(P)))
        for i in 0..<H {
            #expect(abs(clampedA[i] - clampedB[i]) < 1e-6)
        }
    }

    @Test("EmbedCLIOptions parses flags and environment fallbacks")
    func cliOptionsParsing() {
        let envOpts = EmbedCLIOptions.parse(
            ["--serve"],
            env: ["VESPER_EMBED_MODEL_DIR": "/tmp/model", "VESPER_EMBED_MODEL_ID": "arctic-xs"]
        )
        #expect(envOpts.serve)
        #expect(envOpts.modelDir == "/tmp/model")
        #expect(envOpts.modelID == "arctic-xs")

        let flagOpts = EmbedCLIOptions.parse(
            ["--info", "--model-dir", "/opt/bge", "--model-id", "bge-small", "--query-prefix", "q: "],
            env: ["VESPER_EMBED_MODEL_DIR": "/ignored"]
        )
        #expect(flagOpts.info)
        #expect(flagOpts.modelDir == "/opt/bge")
        #expect(flagOpts.modelID == "bge-small")
        #expect(flagOpts.queryPrefix == "q: ")
    }
}

/// Pure scalar BERT reference implementation to cross-check Accelerate GEMM/vDSP kernels.
private func naiveReferenceBertCLS(
    tokenIDs: [Int],
    weights: [String: [Float]],
    H: Int, I: Int, L: Int, heads: Int, eps: Float
) -> [Float] {
    let S = tokenIDs.count
    let headDim = H / heads
    func layerNorm(_ x: [[Float]], _ w: [Float], _ b: [Float]) -> [[Float]] {
        x.map { row in
            let mean = row.reduce(0, +) / Float(row.count)
            let variance = row.reduce(0) { $0 + ($1 - mean) * ($1 - mean) } / Float(row.count)
            let inv = 1.0 / sqrt(variance + eps)
            return (0..<row.count).map { (row[$0] - mean) * inv * w[$0] + b[$0] }
        }
    }
    func linear(_ x: [[Float]], _ w: [Float], _ b: [Float], outDim: Int) -> [[Float]] {
        let inDim = x[0].count
        return x.map { row in
            (0..<outDim).map { o in
                var sum = b[o]
                for k in 0..<inDim { sum += row[k] * w[o * inDim + k] }
                return sum
            }
        }
    }

    let wordW = weights["embeddings.word_embeddings.weight"]!
    let posW = weights["embeddings.position_embeddings.weight"]!
    let typeW = weights["embeddings.token_type_embeddings.weight"]!
    var h: [[Float]] = (0..<S).map { pos in
        let tid = tokenIDs[pos]
        return (0..<H).map { d in wordW[tid * H + d] + posW[pos * H + d] + typeW[d] }
    }
    h = layerNorm(h, weights["embeddings.LayerNorm.weight"]!, weights["embeddings.LayerNorm.bias"]!)

    for l in 0..<L {
        let p = "encoder.layer.\(l)"
        let Q = linear(h, weights["\(p).attention.self.query.weight"]!, weights["\(p).attention.self.query.bias"]!, outDim: H)
        let K = linear(h, weights["\(p).attention.self.key.weight"]!, weights["\(p).attention.self.key.bias"]!, outDim: H)
        let V = linear(h, weights["\(p).attention.self.value.weight"]!, weights["\(p).attention.self.value.bias"]!, outDim: H)

        var ctx = Array(repeating: Array(repeating: Float(0), count: H), count: S)
        let scale = 1.0 / sqrt(Float(headDim))
        for hd in 0..<heads {
            let off = hd * headDim
            for i in 0..<S {
                var sc = (0..<S).map { j -> Float in
                    var dot: Float = 0
                    for d in 0..<headDim { dot += Q[i][off + d] * K[j][off + d] }
                    return dot * scale
                }
                let mx = sc.max() ?? 0
                sc = sc.map { exp($0 - mx) }
                let sum = sc.reduce(0, +)
                let probs = sc.map { $0 / sum }
                for d in 0..<headDim {
                    var acc: Float = 0
                    for j in 0..<S { acc += probs[j] * V[j][off + d] }
                    ctx[i][off + d] = acc
                }
            }
        }
        let attnOut = linear(ctx, weights["\(p).attention.output.dense.weight"]!, weights["\(p).attention.output.dense.bias"]!, outDim: H)
        let added1 = (0..<S).map { i in (0..<H).map { d in h[i][d] + attnOut[i][d] } }
        h = layerNorm(added1, weights["\(p).attention.output.LayerNorm.weight"]!, weights["\(p).attention.output.LayerNorm.bias"]!)

        var inter = linear(h, weights["\(p).intermediate.dense.weight"]!, weights["\(p).intermediate.dense.bias"]!, outDim: I)
        for i in 0..<S {
            for d in 0..<I {
                let x = inter[i][d]
                inter[i][d] = 0.5 * x * (1.0 + erf(x / sqrt(2.0)))
            }
        }
        let ffnOut = linear(inter, weights["\(p).output.dense.weight"]!, weights["\(p).output.dense.bias"]!, outDim: H)
        let added2 = (0..<S).map { i in (0..<H).map { d in h[i][d] + ffnOut[i][d] } }
        h = layerNorm(added2, weights["\(p).output.LayerNorm.weight"]!, weights["\(p).output.LayerNorm.bias"]!)
    }

    let cls = h[0]
    let norm = sqrt(cls.reduce(0) { $0 + $1 * $1 })
    return cls.map { $0 / norm }
}
