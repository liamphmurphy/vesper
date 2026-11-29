import Accelerate
import Foundation

struct BertConfig: Decodable, Sendable {
    let vocabSize: Int
    let hiddenSize: Int
    let numHiddenLayers: Int
    let numAttentionHeads: Int
    let intermediateSize: Int
    let maxPositionEmbeddings: Int
    let typeVocabSize: Int
    let layerNormEps: Float

    enum CodingKeys: String, CodingKey {
        case vocabSize = "vocab_size"
        case hiddenSize = "hidden_size"
        case numHiddenLayers = "num_hidden_layers"
        case numAttentionHeads = "num_attention_heads"
        case intermediateSize = "intermediate_size"
        case maxPositionEmbeddings = "max_position_embeddings"
        case typeVocabSize = "type_vocab_size"
        case layerNormEps = "layer_norm_eps"
    }
}

private struct SentenceTransformersConfig: Decodable {
    let prompts: [String: String]?
}

/// On-device Accelerate-backed BERT retrieval bi-encoder (CLS pooling + L2 normalize).
/// Runs HuggingFace `BertModel` checkpoints (e.g. `Snowflake/snowflake-arctic-embed-xs`,
/// `BAAI/bge-small-en-v1.5`) directly from `config.json` + `vocab.txt` + `model.safetensors`
/// using Apple Silicon AMX (`cblas_sgemm`) and `vDSP` with zero external packages.
final class BertEncoder {
    static let defaultRetrievalQueryPrefix = "Represent this sentence for searching relevant passages: "

    let modelName: String
    let config: BertConfig
    let queryPrefix: String

    private let weights: SafeTensorsFile
    private let tokenizer: WordPieceTokenizer

    private let wordEmbeddings: UnsafePointer<Float>      // [V, H]
    private let positionEmbeddings: UnsafePointer<Float>  // [P, H]
    private let tokenType0: UnsafePointer<Float>          // [H] (row 0 of [type_vocab_size, H])
    private let embLNWeight: UnsafePointer<Float>         // [H]
    private let embLNBias: UnsafePointer<Float>           // [H]
    private let layers: [LayerWeights]

    private struct LayerWeights {
        let qWeight: UnsafePointer<Float>       // [H, H]
        let qBias: UnsafePointer<Float>         // [H]
        let kWeight: UnsafePointer<Float>       // [H, H]
        let kBias: UnsafePointer<Float>         // [H]
        let vWeight: UnsafePointer<Float>       // [H, H]
        let vBias: UnsafePointer<Float>         // [H]
        let attnOutWeight: UnsafePointer<Float> // [H, H]
        let attnOutBias: UnsafePointer<Float>   // [H]
        let attnLNWeight: UnsafePointer<Float>  // [H]
        let attnLNBias: UnsafePointer<Float>    // [H]
        let interWeight: UnsafePointer<Float>   // [I, H]
        let interBias: UnsafePointer<Float>     // [I]
        let ffnOutWeight: UnsafePointer<Float>  // [H, I]
        let ffnOutBias: UnsafePointer<Float>    // [H]
        let outLNWeight: UnsafePointer<Float>   // [H]
        let outLNBias: UnsafePointer<Float>     // [H]
    }

    init(modelDir: URL, modelName: String, queryPrefix: String? = nil) throws {
        let configURL = modelDir.appendingPathComponent("config.json")
        let vocabURL = modelDir.appendingPathComponent("vocab.txt")
        let weightsURL = modelDir.appendingPathComponent("model.safetensors")

        let configData = try Data(contentsOf: configURL)
        let cfg = try JSONDecoder().decode(BertConfig.self, from: configData)
        guard cfg.hiddenSize > 0, cfg.numAttentionHeads > 0, cfg.hiddenSize % cfg.numAttentionHeads == 0 else {
            throw SafeTensorsError.invalidHeader("invalid BERT head dimensions: hidden=\(cfg.hiddenSize) heads=\(cfg.numAttentionHeads)")
        }

        // Resolve asymmetric query prefix: explicit flag > config_sentence_transformers.json > default BGE/Arctic prompt.
        var resolvedPrefix = Self.defaultRetrievalQueryPrefix
        if let explicit = queryPrefix {
            resolvedPrefix = explicit
        } else {
            let stURL = modelDir.appendingPathComponent("config_sentence_transformers.json")
            if let stData = try? Data(contentsOf: stURL),
               let stCfg = try? JSONDecoder().decode(SentenceTransformersConfig.self, from: stData),
               let qPrompt = stCfg.prompts?["query"] {
                resolvedPrefix = qPrompt
            }
        }

        let st = try SafeTensorsFile(url: weightsURL)
        let tok = try WordPieceTokenizer(vocabURL: vocabURL, maxLength: cfg.maxPositionEmbeddings)

        let H = cfg.hiddenSize
        let I = cfg.intermediateSize

        let wordEmb = try st.floatPointer(named: "embeddings.word_embeddings.weight", expectedShape: [cfg.vocabSize, H])
        let posEmb = try st.floatPointer(named: "embeddings.position_embeddings.weight", expectedShape: [cfg.maxPositionEmbeddings, H])
        let typeEmb = try st.floatPointer(named: "embeddings.token_type_embeddings.weight", expectedShape: [cfg.typeVocabSize, H])
        let embLNW = try st.floatPointer(named: "embeddings.LayerNorm.weight", expectedShape: [H])
        let embLNB = try st.floatPointer(named: "embeddings.LayerNorm.bias", expectedShape: [H])

        var builtLayers: [LayerWeights] = []
        builtLayers.reserveCapacity(cfg.numHiddenLayers)
        for i in 0..<cfg.numHiddenLayers {
            let p = "encoder.layer.\(i)"
            builtLayers.append(LayerWeights(
                qWeight: try st.floatPointer(named: "\(p).attention.self.query.weight", expectedShape: [H, H]),
                qBias: try st.floatPointer(named: "\(p).attention.self.query.bias", expectedShape: [H]),
                kWeight: try st.floatPointer(named: "\(p).attention.self.key.weight", expectedShape: [H, H]),
                kBias: try st.floatPointer(named: "\(p).attention.self.key.bias", expectedShape: [H]),
                vWeight: try st.floatPointer(named: "\(p).attention.self.value.weight", expectedShape: [H, H]),
                vBias: try st.floatPointer(named: "\(p).attention.self.value.bias", expectedShape: [H]),
                attnOutWeight: try st.floatPointer(named: "\(p).attention.output.dense.weight", expectedShape: [H, H]),
                attnOutBias: try st.floatPointer(named: "\(p).attention.output.dense.bias", expectedShape: [H]),
                attnLNWeight: try st.floatPointer(named: "\(p).attention.output.LayerNorm.weight", expectedShape: [H]),
                attnLNBias: try st.floatPointer(named: "\(p).attention.output.LayerNorm.bias", expectedShape: [H]),
                interWeight: try st.floatPointer(named: "\(p).intermediate.dense.weight", expectedShape: [I, H]),
                interBias: try st.floatPointer(named: "\(p).intermediate.dense.bias", expectedShape: [I]),
                ffnOutWeight: try st.floatPointer(named: "\(p).output.dense.weight", expectedShape: [H, I]),
                ffnOutBias: try st.floatPointer(named: "\(p).output.dense.bias", expectedShape: [H]),
                outLNWeight: try st.floatPointer(named: "\(p).output.LayerNorm.weight", expectedShape: [H]),
                outLNBias: try st.floatPointer(named: "\(p).output.LayerNorm.bias", expectedShape: [H])
            ))
        }

        self.modelName = modelName
        self.config = cfg
        self.queryPrefix = resolvedPrefix
        self.weights = st
        self.tokenizer = tok
        self.wordEmbeddings = wordEmb
        self.positionEmbeddings = posEmb
        self.tokenType0 = typeEmb
        self.embLNWeight = embLNW
        self.embLNBias = embLNB
        self.layers = builtLayers
    }

    var dimension: Int { config.hiddenSize }

    func embed(_ text: String, isQuery: Bool) -> [Float] {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return Array(repeating: 0, count: config.hiddenSize)
        }
        let input = (isQuery && !queryPrefix.isEmpty) ? (queryPrefix + trimmed) : trimmed
        let tokenIDs = tokenizer.encode(input)
        return forwardCLS(tokenIDs: tokenIDs)
    }

    func embedBatch(_ texts: [String], isQuery: Bool) -> [[Float]] {
        texts.map { embed($0, isQuery: isQuery) }
    }

    /// Runs the BERT encoder on `tokenIDs` and returns the L2-normalized `[CLS]` embedding.
    func forwardCLS(tokenIDs: [Int32]) -> [Float] {
        let S = min(tokenIDs.count, config.maxPositionEmbeddings)
        let H = config.hiddenSize
        let I = config.intermediateSize
        let numHeads = config.numAttentionHeads
        let headDim = H / numHeads
        let invSqrtHeadDim = 1.0 / sqrt(Float(headDim))

        guard S > 0 else { return Array(repeating: 0, count: H) }

        // Reusable scratch buffers for one forward pass.
        var hidden = [Float](repeating: 0, count: S * H)
        var qBuf = [Float](repeating: 0, count: S * H)
        var kBuf = [Float](repeating: 0, count: S * H)
        var vBuf = [Float](repeating: 0, count: S * H)
        var attnCtx = [Float](repeating: 0, count: S * H)
        var projBuf = [Float](repeating: 0, count: S * H)
        var scores = [Float](repeating: 0, count: S * S)
        var interBuf = [Float](repeating: 0, count: S * I)
        var geluTmp = [Float](repeating: 0, count: S * I)

        // 1. Embedding lookup: word + position + token_type[0], then LayerNorm.
        hidden.withUnsafeMutableBufferPointer { hOut in
            let dst = hOut.baseAddress!
            for pos in 0..<S {
                let tid = Int(tokenIDs[pos])
                let safeTid = (tid >= 0 && tid < config.vocabSize) ? tid : Int(tokenizer.unkID)
                let wRow = wordEmbeddings.advanced(by: safeTid * H)
                let pRow = positionEmbeddings.advanced(by: pos * H)
                let outRow = dst.advanced(by: pos * H)
                vDSP_vadd(wRow, 1, pRow, 1, outRow, 1, vDSP_Length(H))
                vDSP_vadd(outRow, 1, tokenType0, 1, outRow, 1, vDSP_Length(H))
            }
            Self.layerNormInPlace(dst, rows: S, cols: H, weight: embLNWeight, bias: embLNBias, eps: config.layerNormEps)
        }

        // 2. Encoder layers.
        for layer in layers {
            // Q, K, V projections: [S, H] = hidden [S, H] * W^T [H, H] + b [H]
            Self.linear(input: hidden, weight: layer.qWeight, bias: layer.qBias, rows: S, inCols: H, outCols: H, output: &qBuf)
            Self.linear(input: hidden, weight: layer.kWeight, bias: layer.kBias, rows: S, inCols: H, outCols: H, output: &kBuf)
            Self.linear(input: hidden, weight: layer.vWeight, bias: layer.vBias, rows: S, inCols: H, outCols: H, output: &vBuf)

            // Multi-head self-attention (zero transpose via strided GEMM leading dims).
            qBuf.withUnsafeBufferPointer { qPtr in
                kBuf.withUnsafeBufferPointer { kPtr in
                    vBuf.withUnsafeBufferPointer { vPtr in
                        attnCtx.withUnsafeMutableBufferPointer { ctxPtr in
                            scores.withUnsafeMutableBufferPointer { sPtr in
                                let qBase = qPtr.baseAddress!
                                let kBase = kPtr.baseAddress!
                                let vBase = vPtr.baseAddress!
                                let cBase = ctxPtr.baseAddress!
                                let scBase = sPtr.baseAddress!

                                for head in 0..<numHeads {
                                    let off = head * headDim
                                    // scores[S, S] = invSqrtHeadDim * Q_h * K_h^T
                                    cblas_sgemm(
                                        CblasRowMajor, CblasNoTrans, CblasTrans,
                                        Int32(S), Int32(S), Int32(headDim),
                                        invSqrtHeadDim,
                                        qBase.advanced(by: off), Int32(H),
                                        kBase.advanced(by: off), Int32(H),
                                        0.0,
                                        scBase, Int32(S)
                                    )
                                    Self.softmaxRowsInPlace(scBase, rows: S, cols: S)
                                    // ctx_h[S, headDim] = scores[S, S] * V_h[S, headDim]
                                    cblas_sgemm(
                                        CblasRowMajor, CblasNoTrans, CblasNoTrans,
                                        Int32(S), Int32(headDim), Int32(S),
                                        1.0,
                                        scBase, Int32(S),
                                        vBase.advanced(by: off), Int32(H),
                                        0.0,
                                        cBase.advanced(by: off), Int32(H)
                                    )
                                }
                            }
                        }
                    }
                }
            }

            // Attention output dense + residual + LayerNorm.
            Self.linear(input: attnCtx, weight: layer.attnOutWeight, bias: layer.attnOutBias, rows: S, inCols: H, outCols: H, output: &projBuf)
            Self.addAndLayerNormInPlace(residual: &hidden, delta: projBuf, rows: S, cols: H, weight: layer.attnLNWeight, bias: layer.attnLNBias, eps: config.layerNormEps)

            // FFN intermediate + exact GELU + FFN output + residual + LayerNorm.
            Self.linear(input: hidden, weight: layer.interWeight, bias: layer.interBias, rows: S, inCols: H, outCols: I, output: &interBuf)
            Self.geluInPlace(&interBuf, scratch: &geluTmp)
            Self.linear(input: interBuf, weight: layer.ffnOutWeight, bias: layer.ffnOutBias, rows: S, inCols: I, outCols: H, output: &projBuf)
            Self.addAndLayerNormInPlace(residual: &hidden, delta: projBuf, rows: S, cols: H, weight: layer.outLNWeight, bias: layer.outLNBias, eps: config.layerNormEps)
        }

        // 3. CLS pooling (token index 0) + L2 normalize.
        var cls = Array(hidden[0..<H])
        var normSq: Float = 0
        vDSP_svesq(cls, 1, &normSq, vDSP_Length(H))
        if normSq > 0 {
            var invNorm = 1.0 / sqrt(normSq)
            vDSP_vsmul(cls, 1, &invNorm, &cls, 1, vDSP_Length(H))
        }
        return cls
    }

    // MARK: - Accelerate Kernels

    /// `output[rows, outCols] = input[rows, inCols] * weight[outCols, inCols]^T + bias[outCols]`
    private static func linear(
        input: [Float],
        weight: UnsafePointer<Float>,
        bias: UnsafePointer<Float>,
        rows: Int,
        inCols: Int,
        outCols: Int,
        output: inout [Float]
    ) {
        input.withUnsafeBufferPointer { inPtr in
            output.withUnsafeMutableBufferPointer { outPtr in
                let dst = outPtr.baseAddress!
                cblas_sgemm(
                    CblasRowMajor, CblasNoTrans, CblasTrans,
                    Int32(rows), Int32(outCols), Int32(inCols),
                    1.0,
                    inPtr.baseAddress!, Int32(inCols),
                    weight, Int32(inCols),
                    0.0,
                    dst, Int32(outCols)
                )
                for r in 0..<rows {
                    let rowPtr = dst.advanced(by: r * outCols)
                    vDSP_vadd(rowPtr, 1, bias, 1, rowPtr, 1, vDSP_Length(outCols))
                }
            }
        }
    }

    private static func addAndLayerNormInPlace(
        residual: inout [Float],
        delta: [Float],
        rows: Int,
        cols: Int,
        weight: UnsafePointer<Float>,
        bias: UnsafePointer<Float>,
        eps: Float
    ) {
        let total = rows * cols
        residual.withUnsafeMutableBufferPointer { resPtr in
            delta.withUnsafeBufferPointer { dPtr in
                let dst = resPtr.baseAddress!
                vDSP_vadd(dst, 1, dPtr.baseAddress!, 1, dst, 1, vDSP_Length(total))
                layerNormInPlace(dst, rows: rows, cols: cols, weight: weight, bias: bias, eps: eps)
            }
        }
    }

    private static func layerNormInPlace(
        _ data: UnsafeMutablePointer<Float>,
        rows: Int,
        cols: Int,
        weight: UnsafePointer<Float>,
        bias: UnsafePointer<Float>,
        eps: Float
    ) {
        let n = vDSP_Length(cols)
        for r in 0..<rows {
            let row = data.advanced(by: r * cols)
            var mean: Float = 0
            vDSP_meanv(row, 1, &mean, n)
            var negMean = -mean
            vDSP_vsadd(row, 1, &negMean, row, 1, n)
            var variance: Float = 0
            vDSP_measqv(row, 1, &variance, n)
            var invStd = 1.0 / sqrt(variance + eps)
            vDSP_vsmul(row, 1, &invStd, row, 1, n)
            vDSP_vma(row, 1, weight, 1, bias, 1, row, 1, n)
        }
    }

    private static func softmaxRowsInPlace(_ data: UnsafeMutablePointer<Float>, rows: Int, cols: Int) {
        let n = vDSP_Length(cols)
        var count = Int32(cols)
        for r in 0..<rows {
            let row = data.advanced(by: r * cols)
            var maxVal: Float = 0
            vDSP_maxv(row, 1, &maxVal, n)
            var negMax = -maxVal
            vDSP_vsadd(row, 1, &negMax, row, 1, n)
            vvexpf(row, row, &count)
            var sum: Float = 0
            vDSP_sve(row, 1, &sum, n)
            if sum > 0 {
                var invSum = 1.0 / sum
                vDSP_vsmul(row, 1, &invSum, row, 1, n)
            }
        }
    }

    /// Exact BERT GELU: `0.5 * x * (1 + erf(x / sqrt(2)))`
    private static func geluInPlace(_ x: inout [Float], scratch: inout [Float]) {
        let count = x.count
        let n = vDSP_Length(count)
        var invSqrt2: Float = 0.7071067811865475
        var one: Float = 1.0
        var half: Float = 0.5
        x.withUnsafeMutableBufferPointer { xPtr in
            scratch.withUnsafeMutableBufferPointer { sPtr in
                let xp = xPtr.baseAddress!
                let sp = sPtr.baseAddress!
                vDSP_vsmul(xp, 1, &invSqrt2, sp, 1, n)
                for i in 0..<count {
                    sp[i] = erff(sp[i])
                }
                vDSP_vsadd(sp, 1, &one, sp, 1, n)
                vDSP_vsmul(sp, 1, &half, sp, 1, n)
                vDSP_vmul(xp, 1, sp, 1, xp, 1, n)
            }
        }
    }
}
