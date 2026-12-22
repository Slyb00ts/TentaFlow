import Foundation
import MLX
import MLXNN
import MLXFast

/// Places of a run of tokens on the time, row and column axes, in this order.
public typealias TokenPlaces = [[Int]]

/// Rotary positions of the language model (`apply_multimodal_rotary_pos_emb` of the reference).
/// Each axis turns its own share of the frequencies, so the model sees where on the page a patch
/// lies. For text the three places are equal, and this is an ordinary RoPE.
public struct MultimodalRoPE {
    private let frequencies: [Float]
    private let axes: [Int]

    public init(headDim: Int, base: Float, sections: [Int]) {
        self.frequencies = stride(from: 0, to: headDim, by: 2).map {
            1 / pow(base, Float($0) / Float(headDim))
        }
        self.axes = sections.enumerated().flatMap { axis, count in
            Array(repeating: axis, count: count)
        }
    }

    /// Cosines and sines `[1, 1, tokens, headDim]`.
    public func callAsFunction(_ places: TokenPlaces, dtype: DType) -> (cos: MLXArray, sin: MLXArray) {
        let count = places[0].count
        var angles: [Float] = []
        angles.reserveCapacity(count * frequencies.count)
        for token in 0..<count {
            for (axis, frequency) in zip(axes, frequencies) {
                angles.append(Float(places[axis][token]) * frequency)
            }
        }
        let half = MLXArray(angles, [1, 1, count, frequencies.count])
        let full = concatenated([half, half], axis: -1)
        return (MLX.cos(full).asType(dtype), MLX.sin(full).asType(dtype))
    }

    static func rotate(_ x: MLXArray, by turn: (cos: MLXArray, sin: MLXArray)) -> MLXArray {
        let half = x.dim(-1) / 2
        let turned = concatenated(
            [-x[.ellipsis, half ..< (2 * half)], x[.ellipsis, 0 ..< half]], axis: -1)
        return x * turn.cos + turned * turn.sin
    }
}

public class KVCache {
    var keys: MLXArray?
    var values: MLXArray?
    public var offset: Int = 0

    public init() {}

    public func update(keys: MLXArray, values: MLXArray) -> (MLXArray, MLXArray) {
        if let existingKeys = self.keys, let existingValues = self.values {
            self.keys = concatenated([existingKeys, keys], axis: 2)
            self.values = concatenated([existingValues, values], axis: 2)
        } else {
            self.keys = keys
            self.values = values
        }
        self.offset += keys.dim(2)
        return (self.keys!, self.values!)
    }

    public func reset() {
        keys = nil
        values = nil
        offset = 0
    }
}

public class ERNIEAttention: Module {
    let config: PaddleOCRVLTextConfig
    let scale: Float
    let numHeads: Int
    let numKVHeads: Int
    let headDim: Int

    @ModuleInfo(key: "q_proj") var qProj: Linear
    @ModuleInfo(key: "k_proj") var kProj: Linear
    @ModuleInfo(key: "v_proj") var vProj: Linear
    @ModuleInfo(key: "o_proj") var oProj: Linear

    public init(config: PaddleOCRVLTextConfig) {
        self.config = config
        self.numHeads = config.numAttentionHeads
        self.numKVHeads = config.numKeyValueHeads
        self.headDim = config.headDim
        self.scale = pow(Float(headDim), -0.5)

        let dim = config.hiddenSize

        self._qProj.wrappedValue = Linear(dim, numHeads * headDim, bias: false)
        self._kProj.wrappedValue = Linear(dim, numKVHeads * headDim, bias: false)
        self._vProj.wrappedValue = Linear(dim, numKVHeads * headDim, bias: false)
        self._oProj.wrappedValue = Linear(numHeads * headDim, dim, bias: false)

        super.init()
    }

    public func callAsFunction(
        _ x: MLXArray,
        turn: (cos: MLXArray, sin: MLXArray),
        cache: KVCache?
    ) -> MLXArray {
        let (B, L, _) = (x.dim(0), x.dim(1), x.dim(2))

        var queries = qProj(x)
        var keys = kProj(x)
        var values = vProj(x)

        queries = queries.reshaped(B, L, numHeads, -1).transposed(0, 2, 1, 3)
        keys = keys.reshaped(B, L, numKVHeads, -1).transposed(0, 2, 1, 3)
        values = values.reshaped(B, L, numKVHeads, -1).transposed(0, 2, 1, 3)

        queries = MultimodalRoPE.rotate(queries, by: turn)
        keys = MultimodalRoPE.rotate(keys, by: turn)

        if let cache = cache {
            (keys, values) = cache.update(keys: keys, values: values)
        }

        // The fused kernel never holds the whole square of attention scores, which for a page of
        // 3600 picture tokens would take close to a gigabyte in every layer.
        let output = MLXFast.scaledDotProductAttention(
            queries: queries, keys: keys, values: values, scale: scale,
            mask: L > 1 ? .causal : .none)

        return oProj(output.transposed(0, 2, 1, 3).reshaped(B, L, -1))
    }
}

public class ERNIEMLP: Module {
    @ModuleInfo(key: "gate_proj") var gateProj: Linear
    @ModuleInfo(key: "up_proj") var upProj: Linear
    @ModuleInfo(key: "down_proj") var downProj: Linear

    public init(config: PaddleOCRVLTextConfig) {
        let hiddenSize = config.hiddenSize
        let intermediateSize = config.intermediateSize

        self._gateProj.wrappedValue = Linear(hiddenSize, intermediateSize, bias: false)
        self._upProj.wrappedValue = Linear(hiddenSize, intermediateSize, bias: false)
        self._downProj.wrappedValue = Linear(intermediateSize, hiddenSize, bias: false)

        super.init()
    }

    public func callAsFunction(_ x: MLXArray) -> MLXArray {
        downProj(silu(gateProj(x)) * upProj(x))
    }
}

public class RMSNorm: Module {
    let eps: Float
    var weight: MLXArray

    public init(dimensions: Int, eps: Float = 1e-6) {
        self.eps = eps
        self.weight = MLXArray.ones([dimensions])
        super.init()
    }

    public func callAsFunction(_ x: MLXArray) -> MLXArray {
        MLXFast.rmsNorm(x, weight: weight, eps: eps)
    }
}

public class ERNIEDecoderLayer: Module {
    @ModuleInfo(key: "self_attn") var selfAttn: ERNIEAttention
    @ModuleInfo(key: "mlp") var mlp: ERNIEMLP
    @ModuleInfo(key: "input_layernorm") var inputLayerNorm: RMSNorm
    @ModuleInfo(key: "post_attention_layernorm") var postAttentionLayerNorm: RMSNorm

    public init(config: PaddleOCRVLTextConfig) {
        self._selfAttn.wrappedValue = ERNIEAttention(config: config)
        self._mlp.wrappedValue = ERNIEMLP(config: config)
        self._inputLayerNorm.wrappedValue = RMSNorm(dimensions: config.hiddenSize, eps: config.rmsNormEps)
        self._postAttentionLayerNorm.wrappedValue = RMSNorm(dimensions: config.hiddenSize, eps: config.rmsNormEps)

        super.init()
    }

    public func callAsFunction(
        _ x: MLXArray,
        turn: (cos: MLXArray, sin: MLXArray),
        cache: KVCache?
    ) -> MLXArray {
        var h = selfAttn(inputLayerNorm(x), turn: turn, cache: cache)
        h = x + h
        let mlpOutput = mlp(postAttentionLayerNorm(h))
        return h + mlpOutput
    }
}

public class ERNIEModelInner: Module {
    @ModuleInfo(key: "embed_tokens") var embedTokens: Embedding
    @ModuleInfo(key: "layers") var layers: [ERNIEDecoderLayer]
    @ModuleInfo(key: "norm") var norm: RMSNorm

    let config: PaddleOCRVLTextConfig
    private let rope: MultimodalRoPE

    public init(config: PaddleOCRVLTextConfig) {
        self.config = config
        self.rope = MultimodalRoPE(
            headDim: config.headDim,
            base: config.ropeTheta,
            sections: config.ropeScaling.mropeSection
        )

        self._embedTokens.wrappedValue = Embedding(embeddingCount: config.vocabSize, dimensions: config.hiddenSize)

        var decoderLayers: [ERNIEDecoderLayer] = []
        for _ in 0..<config.numHiddenLayers {
            decoderLayers.append(ERNIEDecoderLayer(config: config))
        }
        self._layers.wrappedValue = decoderLayers

        self._norm.wrappedValue = RMSNorm(dimensions: config.hiddenSize, eps: config.rmsNormEps)

        super.init()
    }

    public func callAsFunction(
        _ inputIds: MLXArray,
        cache: [KVCache]?
    ) throws -> MLXArray {
        let h = embedTokens(inputIds)
        return try forward(h, cache: cache)
    }

    /// `places` is given when a picture stands among the tokens or stood before them. Without it
    /// the tokens are text that follows the cache.
    public func forward(
        _ inputsEmbeds: MLXArray,
        places: TokenPlaces? = nil,
        cache: [KVCache]?
    ) throws -> MLXArray {
        var h = inputsEmbeds
        let start = cache?.first?.offset ?? 0
        let text = Array(start ..< start + h.dim(1))
        let turn = rope(places ?? [text, text, text], dtype: h.dtype)

        for (i, layer) in layers.enumerated() {
            h = layer(h, turn: turn, cache: cache?[i])
            // A prompt holds thousands of tokens of a picture and is evaluated like the vision
            // tower, layer by layer. A step of the answer is one token.
            if h.dim(1) > 1 { try checkedEval(h) }
        }

        return norm(h)
    }

    public func getEmbedding(_ inputIds: MLXArray) -> MLXArray {
        embedTokens(inputIds)
    }
}

public class ERNIELanguageModel: Module {
    @ModuleInfo(key: "model") var model: ERNIEModelInner
    @ModuleInfo(key: "lm_head") var lmHead: Linear?

    let config: PaddleOCRVLTextConfig
    public let vocabSize: Int

    public init(config: PaddleOCRVLTextConfig) {
        self.config = config
        self.vocabSize = config.vocabSize

        self._model.wrappedValue = ERNIEModelInner(config: config)

        if !config.tieWordEmbeddings {
            self._lmHead.wrappedValue = Linear(config.hiddenSize, config.vocabSize, bias: false)
        }

        super.init()
    }

    public func callAsFunction(
        _ inputIds: MLXArray,
        cache: [KVCache]?
    ) throws -> MLXArray {
        var out = try model(inputIds, cache: cache)
        out = computeLogits(out)
        return out
    }

    public func forward(
        inputsEmbeds: MLXArray,
        cache: [KVCache]?
    ) throws -> MLXArray {
        var out = try model.forward(inputsEmbeds, cache: cache)
        out = computeLogits(out)
        return out
    }

    private func computeLogits(_ hiddenStates: MLXArray) -> MLXArray {
        if let lmHead = lmHead {
            return lmHead(hiddenStates)
        } else {
            return model.embedTokens.asLinear(hiddenStates)
        }
    }

    public func getInputEmbeddings(_ inputIds: MLXArray) -> MLXArray {
        model.getEmbedding(inputIds)
    }

    public func newCache() -> [KVCache] {
        (0..<config.numHiddenLayers).map { _ in KVCache() }
    }
}
