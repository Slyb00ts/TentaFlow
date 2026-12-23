import Foundation
import MLX
import Tokenizers

public class PaddleOCRVLGenerator {
    let model: PaddleOCRVLModel
    let tokenizer: any Tokenizer
    let config: PaddleOCRVLConfig

    private let visionTokenId: Int
    private let visionStartTokenId: Int
    private let visionEndTokenId: Int
    private let stopTokenIds: Set<Int>

    public init(model: PaddleOCRVLModel, tokenizer: any Tokenizer, config: PaddleOCRVLConfig) throws {
        self.model = model
        self.tokenizer = tokenizer
        self.config = config

        self.visionTokenId = config.visionTokenId
        self.visionStartTokenId = config.visionStartTokenId
        self.visionEndTokenId = config.visionEndTokenId
        // Without the end token no page would ever be seen to end.
        guard let end = tokenizer.eosTokenId else {
            throw PaddleOCRVLError.tokenizerLoadFailed("the tokenizer names no end token")
        }
        self.stopTokenIds = [end]
    }

    /// The prompt as `chat_template.jinja` of the model writes it, the only form it was trained on.
    public func buildPrompt(task: PaddleOCRTask = .ocr) -> String {
        "<|begin_of_sentence|>User: <|IMAGE_START|><|IMAGE_PLACEHOLDER|><|IMAGE_END|>\(task.prompt)\nAssistant: "
    }

    public func generate(
        processedImages: ProcessedImages,
        task: PaddleOCRTask = .ocr,
        maxNewTokens: Int = 1024,
        temperature: Float = 0.0,
        topP: Float = 1.0
    ) throws -> GenerationResult {
        let prompt = tokenizer.encode(text: buildPrompt(task: task), addSpecialTokens: false)
        guard let picture = prompt.firstIndex(of: visionTokenId),
            prompt.filter({ $0 == visionTokenId }).count == 1,
            picture > 0, prompt[picture - 1] == visionStartTokenId,
            picture + 1 < prompt.count, prompt[picture + 1] == visionEndTokenId
        else {
            throw PaddleOCRVLError.generationError("the tokenizer has no tokens for a picture")
        }

        let mergeSize = config.visionConfig.spatialMergeSize
        let (rows, columns) = (processedImages.gridH / mergeSize, processedImages.gridW / mergeSize)
        let inputIds =
            prompt[..<picture] + Array(repeating: visionTokenId, count: rows * columns)
            + prompt[(picture + 1)...]
        let places = Self.places(
            tokens: inputIds.count, picture: picture, rows: rows, columns: columns)
        var next = places[0].last! + 1

        // Outside this scope an error of MLX ends the whole process, not the page.
        return try withError { failure in
            let cache = model.newCache()
            var logits = try model.forward(
                inputIds: MLXArray(inputIds.map { Int32($0) }).reshaped(1, -1),
                pixelValues: processedImages.pixelValues,
                gridH: processedImages.gridH,
                gridW: processedImages.gridW,
                places: places,
                cache: cache
            )

            var generated: [Int] = []
            var finished = false
            while generated.count < maxNewTokens {
                try failure.check()
                let scores = logits[0, -1]
                let token =
                    temperature <= 0
                    ? argMax(scores).item(Int.self)
                    : sampleWithTemperature(logits: scores, temperature: temperature, topP: topP)
                try failure.check()

                if stopTokenIds.contains(token) {
                    finished = true
                    break
                }
                generated.append(token)
                logits = try model.forwardGeneration(
                    inputIds: MLXArray([Int32(token)]).reshaped(1, 1),
                    places: [[next], [next], [next]],
                    cache: cache
                )
                next += 1
            }

            return GenerationResult(
                tokens: generated,
                // Decoded together: a character the vocabulary lacks is spread over several tokens.
                text: tokenizer.decode(tokens: generated),
                tokenCount: generated.count,
                promptTokenCount: inputIds.count,
                finished: finished
            )
        }
    }

    public func generate(
        pixelValues: MLXArray,
        task: PaddleOCRTask = .ocr,
        maxNewTokens: Int = 1024,
        temperature: Float = 0.0,
        topP: Float = 1.0
    ) throws -> GenerationResult {
        let (height, width) = (pixelValues.dim(1), pixelValues.dim(2))
        let (gridH, gridW) = (
            height / config.visionConfig.patchSize, width / config.visionConfig.patchSize
        )
        let mergeSize = config.visionConfig.spatialMergeSize
        return try generate(
            processedImages: ProcessedImages(
                pixelValues: pixelValues,
                width: width,
                height: height,
                gridH: gridH,
                gridW: gridW,
                numImageTokens: (gridH / mergeSize) * (gridW / mergeSize)
            ),
            task: task,
            maxNewTokens: maxNewTokens,
            temperature: temperature,
            topP: topP
        )
    }

    /// Where the tokens of the prompt stand (`get_rope_index` of the reference). Text moves along
    /// all three axes at once; a picture stands still in time and spreads over rows and columns.
    private static func places(tokens: Int, picture: Int, rows: Int, columns: Int) -> TokenPlaces {
        let before = Array(0..<picture)
        let patches = 0..<(rows * columns)
        let after = picture + max(rows, columns)
        let rest = Array(after..<(after + tokens - picture - patches.count))
        return [
            before + patches.map { _ in picture } + rest,
            before + patches.map { picture + $0 / columns } + rest,
            before + patches.map { picture + $0 % columns } + rest,
        ]
    }

    private func sampleWithTemperature(logits: MLXArray, temperature: Float, topP: Float) -> Int {
        let scaledLogits = logits / temperature

        if topP < 1.0 {
            let probs = softmax(scaledLogits, axis: -1)
            let sortedIndices = argSort(probs, axis: -1)
            let sortedProbs = take(probs, sortedIndices, axis: -1).squeezed(axis: 0)
            let cumulativeProbs = cumsum(sortedProbs, axis: -1)

            let topProbs = MLX.where(
                cumulativeProbs .> (1 - topP), sortedProbs, zeros(like: sortedProbs))

            let sortedToken = categorical(log(topProbs + 1e-10))
            let token = sortedIndices.squeezed(axis: 0)[sortedToken]
            return token.item(Int.self)
        } else {
            let sample = categorical(scaledLogits)
            return sample.item(Int.self)
        }
    }

    public func generateBatch(
        batchImages: BatchProcessedImages,
        task: PaddleOCRTask = .ocr,
        maxNewTokens: Int = 1024,
        temperature: Float = 0.0,
        topP: Float = 1.0
    ) throws -> BatchGenerationResult {
        let results = try batchImages.items.map { processedImages in
            try generate(
                processedImages: processedImages,
                task: task,
                maxNewTokens: maxNewTokens,
                temperature: temperature,
                topP: topP
            )
        }
        return BatchGenerationResult(results: results)
    }
}

public struct GenerationResult: Sendable {
    public let tokens: [Int]
    public let text: String
    public let tokenCount: Int
    public let promptTokenCount: Int
    /// The model itself ended the text. False when it was cut at the token limit.
    public let finished: Bool
}

public struct BatchGenerationResult: Sendable {
    public let results: [GenerationResult]

    public var texts: [String] {
        results.map { $0.text }
    }

    public var batchSize: Int {
        results.count
    }
}
