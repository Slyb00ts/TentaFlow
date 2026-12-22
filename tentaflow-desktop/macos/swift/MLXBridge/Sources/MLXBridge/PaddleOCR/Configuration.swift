import Foundation

public struct PaddleOCRVLVisionConfig: Codable, Sendable {
    public var hiddenSize: Int
    public var numHiddenLayers: Int
    public var numAttentionHeads: Int
    public var numChannels: Int
    public var imageSize: Int
    public var patchSize: Int
    public var hiddenAct: String
    public var layerNormEps: Float
    public var attentionDropout: Float
    public var intermediateSize: Int
    public var projectorHiddenAct: String
    public var spatialMergeSize: Int

    enum CodingKeys: String, CodingKey {
        case hiddenSize = "hidden_size"
        case numHiddenLayers = "num_hidden_layers"
        case numAttentionHeads = "num_attention_heads"
        case numChannels = "num_channels"
        case imageSize = "image_size"
        case patchSize = "patch_size"
        case hiddenAct = "hidden_act"
        case layerNormEps = "layer_norm_eps"
        case attentionDropout = "attention_dropout"
        case intermediateSize = "intermediate_size"
        case projectorHiddenAct = "projector_hidden_act"
        case spatialMergeSize = "spatial_merge_size"
    }

    public init(
        hiddenSize: Int = 1024,
        numHiddenLayers: Int = 24,
        numAttentionHeads: Int = 16,
        numChannels: Int = 3,
        imageSize: Int = 448,
        patchSize: Int = 14,
        hiddenAct: String = "gelu",
        layerNormEps: Float = 1e-6,
        attentionDropout: Float = 0.0,
        intermediateSize: Int = 4096,
        projectorHiddenAct: String = "gelu",
        spatialMergeSize: Int = 2
    ) {
        self.hiddenSize = hiddenSize
        self.numHiddenLayers = numHiddenLayers
        self.numAttentionHeads = numAttentionHeads
        self.numChannels = numChannels
        self.imageSize = imageSize
        self.patchSize = patchSize
        self.hiddenAct = hiddenAct
        self.layerNormEps = layerNormEps
        self.attentionDropout = attentionDropout
        self.intermediateSize = intermediateSize
        self.projectorHiddenAct = projectorHiddenAct
        self.spatialMergeSize = spatialMergeSize
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        self.hiddenSize = try container.decodeIfPresent(Int.self, forKey: .hiddenSize) ?? 1024
        self.numHiddenLayers = try container.decodeIfPresent(Int.self, forKey: .numHiddenLayers) ?? 24
        self.numAttentionHeads = try container.decodeIfPresent(Int.self, forKey: .numAttentionHeads) ?? 16
        self.numChannels = try container.decodeIfPresent(Int.self, forKey: .numChannels) ?? 3
        self.imageSize = try container.decodeIfPresent(Int.self, forKey: .imageSize) ?? 448
        self.patchSize = try container.decodeIfPresent(Int.self, forKey: .patchSize) ?? 14
        self.hiddenAct = try container.decodeIfPresent(String.self, forKey: .hiddenAct) ?? "gelu"
        self.layerNormEps = try container.decodeIfPresent(Float.self, forKey: .layerNormEps) ?? 1e-6
        self.attentionDropout = try container.decodeIfPresent(Float.self, forKey: .attentionDropout) ?? 0.0
        self.intermediateSize = try container.decodeIfPresent(Int.self, forKey: .intermediateSize) ?? 4096
        self.projectorHiddenAct = try container.decodeIfPresent(String.self, forKey: .projectorHiddenAct) ?? "gelu"
        self.spatialMergeSize = try container.decodeIfPresent(Int.self, forKey: .spatialMergeSize) ?? 2
    }
}

/// How the frequencies of the rotary positions are shared between the time, row and column axes.
public struct PaddleOCRVLRopeScaling: Codable, Sendable {
    public var mropeSection: [Int]

    enum CodingKeys: String, CodingKey {
        case mropeSection = "mrope_section"
    }

    public init(mropeSection: [Int] = [16, 24, 24]) {
        self.mropeSection = mropeSection
    }
}

public struct PaddleOCRVLTextConfig: Codable, Sendable {
    public var vocabSize: Int
    public var hiddenSize: Int
    public var intermediateSize: Int
    public var numHiddenLayers: Int
    public var numAttentionHeads: Int
    public var numKeyValueHeads: Int
    public var headDim: Int
    public var hiddenAct: String
    public var maxPositionEmbeddings: Int
    public var rmsNormEps: Float
    public var ropeTheta: Float
    public var ropeScaling: PaddleOCRVLRopeScaling
    public var tieWordEmbeddings: Bool

    enum CodingKeys: String, CodingKey {
        case vocabSize = "vocab_size"
        case hiddenSize = "hidden_size"
        case intermediateSize = "intermediate_size"
        case numHiddenLayers = "num_hidden_layers"
        case numAttentionHeads = "num_attention_heads"
        case numKeyValueHeads = "num_key_value_heads"
        case headDim = "head_dim"
        case hiddenAct = "hidden_act"
        case maxPositionEmbeddings = "max_position_embeddings"
        case rmsNormEps = "rms_norm_eps"
        case ropeTheta = "rope_theta"
        case ropeScaling = "rope_scaling"
        case tieWordEmbeddings = "tie_word_embeddings"
    }

    public init(
        vocabSize: Int = 48000,
        hiddenSize: Int = 896,
        intermediateSize: Int = 4864,
        numHiddenLayers: Int = 24,
        numAttentionHeads: Int = 16,
        numKeyValueHeads: Int = 2,
        headDim: Int = 128,
        hiddenAct: String = "silu",
        maxPositionEmbeddings: Int = 32768,
        rmsNormEps: Float = 1e-6,
        ropeTheta: Float = 10_000,
        ropeScaling: PaddleOCRVLRopeScaling = PaddleOCRVLRopeScaling(),
        tieWordEmbeddings: Bool = false
    ) {
        self.vocabSize = vocabSize
        self.hiddenSize = hiddenSize
        self.intermediateSize = intermediateSize
        self.numHiddenLayers = numHiddenLayers
        self.numAttentionHeads = numAttentionHeads
        self.numKeyValueHeads = numKeyValueHeads
        self.headDim = headDim
        self.hiddenAct = hiddenAct
        self.maxPositionEmbeddings = maxPositionEmbeddings
        self.rmsNormEps = rmsNormEps
        self.ropeTheta = ropeTheta
        self.ropeScaling = ropeScaling
        self.tieWordEmbeddings = tieWordEmbeddings
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        self.vocabSize = try container.decodeIfPresent(Int.self, forKey: .vocabSize) ?? 48000
        self.hiddenSize = try container.decodeIfPresent(Int.self, forKey: .hiddenSize) ?? 896
        self.intermediateSize = try container.decodeIfPresent(Int.self, forKey: .intermediateSize) ?? 4864
        self.numHiddenLayers = try container.decodeIfPresent(Int.self, forKey: .numHiddenLayers) ?? 24
        self.numAttentionHeads = try container.decodeIfPresent(Int.self, forKey: .numAttentionHeads) ?? 16
        self.numKeyValueHeads = try container.decodeIfPresent(Int.self, forKey: .numKeyValueHeads) ?? 2
        self.headDim = try container.decodeIfPresent(Int.self, forKey: .headDim) ?? 128
        self.hiddenAct = try container.decodeIfPresent(String.self, forKey: .hiddenAct) ?? "silu"
        self.maxPositionEmbeddings = try container.decodeIfPresent(Int.self, forKey: .maxPositionEmbeddings) ?? 32768
        self.rmsNormEps = try container.decodeIfPresent(Float.self, forKey: .rmsNormEps) ?? 1e-6
        self.ropeTheta = try container.decodeIfPresent(Float.self, forKey: .ropeTheta) ?? 10_000
        self.ropeScaling = try container.decodeIfPresent(PaddleOCRVLRopeScaling.self, forKey: .ropeScaling) ?? PaddleOCRVLRopeScaling()
        self.tieWordEmbeddings = try container.decodeIfPresent(Bool.self, forKey: .tieWordEmbeddings) ?? false
    }
}

public struct PaddleOCRVLConfig: Codable, Sendable {
    public var visionConfig: PaddleOCRVLVisionConfig
    public var textConfig: PaddleOCRVLTextConfig
    public var imageTokenIndex: Int
    public var visionStartTokenId: Int
    public var visionEndTokenId: Int
    public var visionTokenId: Int

    enum CodingKeys: String, CodingKey {
        case visionConfig = "vision_config"
        case textConfig = "text_config"
        case imageTokenIndex = "image_token_index"
        case visionStartTokenId = "vision_start_token_id"
        case visionEndTokenId = "vision_end_token_id"
        case visionTokenId = "vision_token_id"
    }

    public init(
        visionConfig: PaddleOCRVLVisionConfig = PaddleOCRVLVisionConfig(),
        textConfig: PaddleOCRVLTextConfig = PaddleOCRVLTextConfig(),
        imageTokenIndex: Int = 151655,
        visionStartTokenId: Int = 151652,
        visionEndTokenId: Int = 151653,
        visionTokenId: Int = 151654
    ) {
        self.visionConfig = visionConfig
        self.textConfig = textConfig
        self.imageTokenIndex = imageTokenIndex
        self.visionStartTokenId = visionStartTokenId
        self.visionEndTokenId = visionEndTokenId
        self.visionTokenId = visionTokenId
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        self.visionConfig = try container.decodeIfPresent(PaddleOCRVLVisionConfig.self, forKey: .visionConfig) ?? PaddleOCRVLVisionConfig()
        self.textConfig = try container.decodeIfPresent(PaddleOCRVLTextConfig.self, forKey: .textConfig) ?? PaddleOCRVLTextConfig()
        self.imageTokenIndex = try container.decodeIfPresent(Int.self, forKey: .imageTokenIndex) ?? 151655
        self.visionStartTokenId = try container.decodeIfPresent(Int.self, forKey: .visionStartTokenId) ?? 151652
        self.visionEndTokenId = try container.decodeIfPresent(Int.self, forKey: .visionEndTokenId) ?? 151653
        self.visionTokenId = try container.decodeIfPresent(Int.self, forKey: .visionTokenId) ?? 151654
    }

    public static func load(from directory: URL) throws -> PaddleOCRVLConfig {
        let configURL = directory.appendingPathComponent("config.json")
        let data = try Data(contentsOf: configURL)

        let raw = try JSONSerialization.jsonObject(with: data, options: []) as? [String: Any] ?? [:]
        let decoder = JSONDecoder()

        let visionConfig: PaddleOCRVLVisionConfig
        if let visionDict = raw["vision_config"] as? [String: Any] {
            let visionData = try JSONSerialization.data(withJSONObject: visionDict, options: [])
            visionConfig = try decoder.decode(PaddleOCRVLVisionConfig.self, from: visionData)
        } else {
            visionConfig = PaddleOCRVLVisionConfig()
        }

        // Pola LLM sa na TOP-LEVEL config.json (brak `text_config`) - dekodujemy
        // PaddleOCRVLTextConfig z calego configu.
        let textConfig: PaddleOCRVLTextConfig
        if let textDict = raw["text_config"] as? [String: Any] {
            let textData = try JSONSerialization.data(withJSONObject: textDict, options: [])
            textConfig = try decoder.decode(PaddleOCRVLTextConfig.self, from: textData)
        } else {
            textConfig = (try? decoder.decode(PaddleOCRVLTextConfig.self, from: data)) ?? PaddleOCRVLTextConfig()
        }

        // Placeholder obrazu w sekwencji to `image_token_id` (brak `vision_token_id`).
        let imageTokenIndex = (raw["image_token_id"] as? Int) ?? 100295
        let visionStartTokenId = (raw["vision_start_token_id"] as? Int) ?? 101305
        let visionEndTokenId = (raw["vision_end_token_id"] as? Int) ?? 101306
        let visionTokenId = (raw["image_token_id"] as? Int) ?? 100295

        return PaddleOCRVLConfig(
            visionConfig: visionConfig,
            textConfig: textConfig,
            imageTokenIndex: imageTokenIndex,
            visionStartTokenId: visionStartTokenId,
            visionEndTokenId: visionEndTokenId,
            visionTokenId: visionTokenId
        )
    }
}

/// `preprocessor_config.json` of the model. The defaults are the values published with
/// PaddleOCR-VL, for a conversion that ships its weights without the file.
public struct PaddleOCRVLPreprocessorConfig: Codable, Sendable {
    public var imageMean: [Float]
    public var imageStd: [Float]
    public var minPixels: Int
    public var maxPixels: Int

    enum CodingKeys: String, CodingKey {
        case imageMean = "image_mean"
        case imageStd = "image_std"
        case minPixels = "min_pixels"
        case maxPixels = "max_pixels"
    }

    public init(
        imageMean: [Float] = [0.5, 0.5, 0.5],
        imageStd: [Float] = [0.5, 0.5, 0.5],
        minPixels: Int = 147_384,
        maxPixels: Int = 2_822_400
    ) {
        self.imageMean = imageMean
        self.imageStd = imageStd
        self.minPixels = minPixels
        self.maxPixels = maxPixels
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        let published = Self()
        self.imageMean = try container.decodeIfPresent([Float].self, forKey: .imageMean) ?? published.imageMean
        self.imageStd = try container.decodeIfPresent([Float].self, forKey: .imageStd) ?? published.imageStd
        self.minPixels = try container.decodeIfPresent(Int.self, forKey: .minPixels) ?? published.minPixels
        self.maxPixels = try container.decodeIfPresent(Int.self, forKey: .maxPixels) ?? published.maxPixels
    }

    public static func load(from directory: URL) throws -> PaddleOCRVLPreprocessorConfig {
        let url = directory.appendingPathComponent("preprocessor_config.json")
        guard FileManager.default.fileExists(atPath: url.path) else { return Self() }
        let config = try JSONDecoder().decode(Self.self, from: Data(contentsOf: url))
        guard config.imageMean.count == 3, config.imageStd.count == 3 else {
            throw PaddleOCRVLError.configurationError("image_mean and image_std need three channels")
        }
        return config
    }
}

public struct PaddleOCRVLTokens {
    public static let imageToken = "<image>"
    public static let visionStartToken = "<|vision_start|>"
    public static let visionEndToken = "<|vision_end|>"
    public static let visionPadToken = "<|vision_pad|>"
}

public enum PaddleOCRTask: String, CaseIterable, Sendable {
    case ocr = "ocr"
    case table = "table"
    case formula = "formula"
    case chart = "chart"

    public var prompt: String {
        switch self {
        case .ocr: return "OCR:"
        case .table: return "Table Recognition:"
        case .formula: return "Formula Recognition:"
        case .chart: return "Chart Recognition:"
        }
    }
}
