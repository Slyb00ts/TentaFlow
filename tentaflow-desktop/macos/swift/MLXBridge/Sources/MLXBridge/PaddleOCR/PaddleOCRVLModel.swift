import Foundation
import MLX
import MLXNN

public class PaddleOCRVLModel: Module {
    @ModuleInfo(key: "vision_model") public var visionModel: NaViTVisionEncoder
    @ModuleInfo(key: "multi_modal_projector") var projector: MultiModalProjector
    @ModuleInfo(key: "model") public var languageModel: ERNIEModelInner
    @ModuleInfo(key: "lm_head") public var lmHead: Linear

    let config: PaddleOCRVLConfig

    public init(config: PaddleOCRVLConfig) {
        self.config = config

        self._visionModel.wrappedValue = NaViTVisionEncoder(config: config.visionConfig)
        self._projector.wrappedValue = MultiModalProjector(config: config)
        self._languageModel.wrappedValue = ERNIEModelInner(config: config.textConfig)
        self._lmHead.wrappedValue = Linear(
            config.textConfig.hiddenSize,
            config.textConfig.vocabSize,
            bias: false
        )

        super.init()
    }

    public func getImageFeatures(_ pixelValues: MLXArray, gridH: Int, gridW: Int) throws -> MLXArray {
        let visionFeatures = try visionModel.getImageFeatures(pixelValues, gridH: gridH, gridW: gridW)  // [1, N, D]
        let merged = projector(visionFeatures.squeezed(axis: 0), gridH: gridH, gridW: gridW)         // [tokens, textHidden]
        return merged.expandedDimensions(axis: 0)                                                    // [1, tokens, textHidden]
    }

    public func mergeInputIdsWithImageFeatures(
        inputIds: MLXArray,
        imageFeatures: MLXArray
    ) throws -> MLXArray {
        let inputsEmbeds = languageModel.getEmbedding(inputIds)
        let imageTokenMask = inputIds .== config.visionTokenId

        return try mergeEmbeddings(
            inputsEmbeds: inputsEmbeds,
            imageFeatures: imageFeatures,
            mask: imageTokenMask
        )
    }

    private func mergeEmbeddings(
        inputsEmbeds: MLXArray,
        imageFeatures: MLXArray,
        mask: MLXArray
    ) throws -> MLXArray {
        let seqLen = inputsEmbeds.dim(1)
        let numImageTokens = imageFeatures.dim(1)

        let maskInt = mask.asType(.int32)
        let firstTrueIdxArray = argMax(maskInt, axis: 1)
        let firstTrueIdx = firstTrueIdxArray[0].item(Int.self)

        let prePad = firstTrueIdx
        let postPad = seqLen - firstTrueIdx - numImageTokens

        var alignedImageFeatures = imageFeatures
        if prePad > 0 || postPad > 0 {
            let paddingWidths: [IntOrPair] = [[0, 0], [prePad, max(0, postPad)], [0, 0]]
            alignedImageFeatures = padded(imageFeatures, widths: paddingWidths)
        }

        if alignedImageFeatures.dim(1) > seqLen {
            alignedImageFeatures = alignedImageFeatures[0..., 0..<seqLen, 0...]
        } else if alignedImageFeatures.dim(1) < seqLen {
            let extraPad = seqLen - alignedImageFeatures.dim(1)
            let extraPadWidths: [IntOrPair] = [[0, 0], [0, extraPad], [0, 0]]
            alignedImageFeatures = padded(alignedImageFeatures, widths: extraPadWidths)
        }

        let expandedMask = mask.expandedDimensions(axis: -1)

        try checkedEval(expandedMask)
        try checkedEval(alignedImageFeatures)
        try checkedEval(inputsEmbeds)

        return MLX.which(expandedMask, alignedImageFeatures, inputsEmbeds)
    }

    public func forward(
        inputIds: MLXArray,
        pixelValues: MLXArray?,
        gridH: Int? = nil,
        gridW: Int? = nil,
        places: TokenPlaces? = nil,
        cache: [KVCache]?
    ) throws -> MLXArray {
        var inputsEmbeds: MLXArray

        if let pixelValues = pixelValues, let gh = gridH, let gw = gridW {
            let imageFeatures = try getImageFeatures(pixelValues, gridH: gh, gridW: gw)
            try checkedEval(imageFeatures)
            inputsEmbeds = try mergeInputIdsWithImageFeatures(
                inputIds: inputIds,
                imageFeatures: imageFeatures
            )
        } else {
            inputsEmbeds = languageModel.getEmbedding(inputIds)
        }

        let hiddenStates = try languageModel.forward(inputsEmbeds, places: places, cache: cache)
        // Only what follows the prompt is asked for, and the scores of a whole page of patches
        // over the vocabulary would take most of a gigabyte.
        return lmHead(hiddenStates[0..., (hiddenStates.dim(1) - 1)..., 0...])
    }

    public func forwardGeneration(
        inputIds: MLXArray,
        places: TokenPlaces? = nil,
        cache: [KVCache]?
    ) throws -> MLXArray {
        let embeds = languageModel.getEmbedding(inputIds)
        let hiddenStates = try languageModel.forward(embeds, places: places, cache: cache)
        return lmHead(hiddenStates)
    }

    public func newCache() -> [KVCache] {
        (0..<config.textConfig.numHiddenLayers).map { _ in KVCache() }
    }
}

extension PaddleOCRVLModel {
    public static func load(from directory: URL) throws -> PaddleOCRVLModel {
        let config = try PaddleOCRVLConfig.load(from: directory)
        let sections = config.textConfig.ropeScaling.mropeSection
        guard sections.count == 3, sections.reduce(0, +) * 2 == config.textConfig.headDim else {
            throw PaddleOCRVLError.configurationError("mrope_section does not cover head_dim")
        }
        let model = PaddleOCRVLModel(config: config)
        try loadWeights(for: model, from: directory)
        return model
    }

    private static func loadWeights(for model: PaddleOCRVLModel, from directory: URL) throws {
        let fileManager = FileManager.default
        let contents = try fileManager.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
        let safetensorFiles = contents.filter { $0.pathExtension == "safetensors" }

        if safetensorFiles.isEmpty {
            throw PaddleOCRVLError.modelLoadFailed("No safetensors files found in \(directory.path)")
        }

        var allWeights: [String: MLXArray] = [:]

        for file in safetensorFiles {
            let weights = try MLX.loadArrays(url: file)
            for (key, value) in weights {
                allWeights[key] = value
            }
        }

        let sanitizedWeights = sanitizeWeights(allWeights)
        let parameters = ModuleParameters.unflattened(sanitizedWeights)
        // A checkpoint that lacks a part would leave it random, and the pages read with it wrong.
        try model.update(parameters: parameters, verify: .all)
        // MLX reads a file when its arrays are first used. The caller measures the version of the
        // files around this call, so everything has to be in memory when it returns.
        eval(model.parameters())
    }

    /// Mapowanie kluczy obecnego checkpointu PaddlePaddle/PaddleOCR-VL na nasze
    /// moduly: `visual.vision_model.X`->`vision_model.X`, `mlp_AR.X`->
    /// `multi_modal_projector.X`. `head.*` pomijane (MAP head nieuzywany w VLM).
    /// Conv patch_embedding: PyTorch [out,in,kh,kw] -> MLX [out,kh,kw,in].
    private static func sanitizeWeights(_ weights: [String: MLXArray]) -> [String: MLXArray] {
        var result: [String: MLXArray] = [:]

        for (key, value) in weights {
            if key.contains("rotary_emb.inv_freq") { continue }
            // head MAP - nie modelowany.
            if key.hasPrefix("visual.vision_model.head.") { continue }

            var newKey = key
            if key.hasPrefix("visual.") {
                newKey = String(key.dropFirst("visual.".count))  // visual.vision_model.X -> vision_model.X
            } else if key.hasPrefix("mlp_AR.") {
                newKey = "multi_modal_projector." + String(key.dropFirst("mlp_AR.".count))
            }

            var adjustedValue = value
            if newKey == "vision_model.embeddings.patch_embedding.weight", value.ndim == 4 {
                adjustedValue = value.transposed(0, 2, 3, 1)
            }

            result[newKey] = adjustedValue
        }

        return result
    }
}
