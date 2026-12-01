// =============================================================================
// Plik: MLXBridge.swift
// Opis: Mostek mlx-swift / MLXLLM dla TentaFlow desktop macOS. Adaptacja
//       tentaflow-mobile/ios/TentaFlowAI/MLXSwiftEngine.swift gdzie Bielik
//       4.5B 4-bit dziala bez zarzutu. Eksportuje cztery `@_cdecl` funkcje
//       ktorych Rust desktop bin uzywa do FFI registration:
//         MLXBridge_loadModel
//         MLXBridge_unloadModel
//         MLXBridge_generate
//         MLXBridge_modelInfo
//       Plus akcesor `MLXBridge_getContext` zwracajacy pointer na singleton
//       silnika - Rust przekazuje go jako `context` do callbackow.
//
//       The engine keeps several LLMs resident, keyed by model directory:
//       load adds one, unload releases one, and generate/modelInfo name the
//       model they address.
// =============================================================================

import Foundation
import HuggingFace
import MLX
import MLXEmbedders
import MLXHuggingFace
import MLXLLM
import MLXLMCommon
import Tokenizers

/// Silnik MLX na macOS - singleton zarzadzajacy modelem MLX i FFI callbacks.
/// @unchecked Sendable: dostep z watkow FFI Rusta jest serializowany przez
/// DispatchSemaphore w kazdej metodzie (Swift 6 nie widzi tego sam).
public final class MLXBridgeEngine: @unchecked Sendable {
    /// Globalny singleton - Swift gwarantuje thread-safe lazy init.
    public static let shared = MLXBridgeEngine()

    /// One resident LLM. `weightBytes` is what loading it added to MLX's
    /// active memory, so a generation can tell its own model from the others.
    private struct LoadedLLM {
        let container: ModelContainer
        let weightBytes: Int
        let outputRules: OutputRules
    }

    /// What a model's own files say about its output, beyond the weights.
    private struct OutputRules {
        /// Token ids the model must never produce (`suppress_tokens` in
        /// `generation_config.json`). Gemma 4 12B lists its image/audio closing
        /// markers there; sampled freely they land mid-sentence and replace the
        /// word that belonged in that place.
        var suppressedTokens: [Int] = []
        /// Markers around the model's reasoning: `soc_token` / `eoc_token` of
        /// `tokenizer_config.json`, or `<think>` / `</think>` when the model's
        /// chat template writes those. Text between them is not part of the
        /// answer.
        var channelOpen: String?
        var channelClose: String?

        static func read(from directory: URL) -> OutputRules {
            func object(_ file: String) -> [String: Any] {
                guard let data = try? Data(contentsOf: directory.appending(component: file)),
                    let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
                else { return [:] }
                return json
            }
            var rules = OutputRules()
            rules.suppressedTokens = object("generation_config.json")["suppress_tokens"] as? [Int] ?? []
            let tokenizer = object("tokenizer_config.json")
            rules.channelOpen = tokenizer["soc_token"] as? String
            rules.channelClose = tokenizer["eoc_token"] as? String
            if rules.channelOpen == nil {
                let template =
                    (try? String(contentsOf: directory.appending(component: "chat_template.jinja"), encoding: .utf8))
                    ?? tokenizer["chat_template"] as? String ?? ""
                if template.contains(Self.thinkOpen), template.contains(Self.thinkClose) {
                    rules.channelOpen = Self.thinkOpen
                    rules.channelClose = Self.thinkClose
                }
            }
            return rules
        }

        private static let thinkOpen = "<think>"
        private static let thinkClose = "</think>"

        /// A template that switches reasoning on ends the prompt with the
        /// opening marker, so the generated text starts inside the reasoning.
        func opensReasoning(prompt: String) -> Bool {
            guard let open = channelOpen, !open.isEmpty else { return false }
            return prompt.trimmingCharacters(in: .whitespacesAndNewlines).hasSuffix(open)
        }

        /// `text` without its reasoning channel: closed channels are cut out,
        /// and an open one hides everything after its marker until it closes.
        func answer(in text: String, startsInReasoning: Bool) -> String {
            guard let open = channelOpen, let close = channelClose, !open.isEmpty, !close.isEmpty
            else { return text }
            var rest = Substring(text)
            var visible = ""
            if startsInReasoning {
                guard let end = rest.range(of: close) else { return visible }
                rest = rest[end.upperBound...]
            }
            while let start = rest.range(of: open) {
                visible += rest[..<start.lowerBound]
                guard let end = rest.range(of: close, range: start.upperBound..<rest.endIndex)
                else { return visible }
                rest = rest[end.upperBound...]
            }
            return visible + rest
        }
    }

    /// Applies the usual sampling penalties, then rules out the tokens the
    /// model's generation config forbids.
    private struct SuppressTokensProcessor: LogitProcessor {
        var base: LogitProcessor?
        let indices: MLXArray
        let floor: MLXArray

        init(base: LogitProcessor?, tokens: [Int]) {
            self.base = base
            indices = MLXArray(tokens.map { UInt32($0) })[.newAxis, 0...]
            floor = MLXArray(Array(repeating: -Float.infinity, count: tokens.count))[.newAxis, 0...]
        }

        mutating func prompt(_ prompt: MLXArray) {
            base?.prompt(prompt)
        }

        func process(logits: MLXArray) -> MLXArray {
            let logits = base?.process(logits: logits) ?? logits
            return putAlong(logits, indices, values: floor.asType(logits.dtype), axis: -1)
        }

        mutating func didSample(token: MLXArray) {
            base?.didSample(token: token)
        }
    }

    /// Resident LLMs keyed by model directory. Guarded by `stateLock`: loads,
    /// unloads and generations arrive on different Rust threads.
    private var llmModels: [String: LoadedLLM] = [:]
    private let stateLock = NSLock()
    /// One generation at a time across all models: MLX's memory limit is
    /// process-global, and the per-generation guard measures global memory.
    private let generationLock = NSLock()
    private let promptCaches = PromptCacheStore()

    /// Kontener modelu embeddingow (osobny od LLM - moga wspolistniec).
    /// Ladowany przez `loadModel` gdy katalog ma `1_Pooling/config.json`
    /// (sentence-transformers, np. jina-embeddings-v5 / Qwen3-Embedding).
    private var embedderContainer: EmbedderModelContainer?
    private var embedderModelPath: String?

    /// Whether the embedder slot holds a model. Read by `MLXBridge_embed` to
    /// tell "not loaded yet" (a node restart reloads it in the background)
    /// from a failed embedding.
    public var hasEmbedder: Bool { embedderContainer != nil }

    /// Kontener rerankera - ODDZIELNY od embeddera. Embedder (jina-embed-mlx)
    /// i reranker (jina-reranker-v3-mlx) sa osobnymi embedded serwisami i oba
    /// wchodza przez `loadEmbedder`; dziela jeden `MLXBridgeEngine`, wiec musza
    /// trzymac wlasne kontenery/sciezki, inaczej zdeployowany drugi nadpisuje
    /// pierwszy. Backbone Qwen3 rerankera (bez projektora) laduje sie tutaj.
    private var rerankerContainer: EmbedderModelContainer?
    /// Oryginalny katalog modelu rerankera (z `projector.safetensors`) - zrodlo
    /// dla `RerankEngine.loadProjector`, niezalezne od `modelPath` embeddera.
    private var rerankerModelPath: String?

    /// Wagi projektora rerankera (linear1 [512,1024], linear2 [512,512]),
    /// lazy-ladowane z `projector.safetensors` przy pierwszym `rerank`. Model
    /// Qwen3 rerankera zyje w `rerankerContainer`.
    private var rerankProjector: (MLXArray, MLXArray)?
    /// Katalog, z ktorego zaladowano `rerankProjector` - pozwala wykryc zmiane
    /// modelu i przeladowac projector.
    private var rerankModelDir: String?

    private init() {
        // Limit cache GPU - wystarczy duzo dla M-series, ale nie bezgranicznie.
        // 256 MB dziala dobrze dla modeli 4-7B 4-bit; wieksze modele beda
        // korzystac z system memory through unified memory architecture.
        MLX.GPU.set(cacheLimit: 256 * 1024 * 1024)
    }

    /// Laduje model z podanej sciezki. Synchroniczne (blokuje watek wolajacy).
    public func loadModel(path: String) -> Bool {
        print("[MLXBridge] Ladowanie modelu: \(path)")

        let url = URL(filePath: path)
        guard FileManager.default.fileExists(atPath: path) else {
            print("[MLXBridge] Sciezka nie istnieje: \(path)")
            return false
        }

        // Sentence-transformers (embeddingi) maja `1_Pooling/config.json` -
        // wtedy ladujemy przez EmbedderModelFactory zamiast LLMModelFactory.
        let poolingConfig = url.appending(components: "1_Pooling", "config.json")
        if FileManager.default.fileExists(atPath: poolingConfig.path) {
            return loadEmbedder(url: url, path: path)
        }

        let semaphore = DispatchSemaphore(value: 0)
        var success = false
        let activeBefore = MLX.GPU.snapshot().activeMemory

        Task {
            do {
                let config = ModelConfiguration(directory: url)
                // 3.x odpial tokenizer/downloader: makra MLXHuggingFace wstrzykuja
                // HubApi (HuggingFace) i loader tokenizera (Tokenizers).
                let container = try await LLMModelFactory.shared.loadContainer(
                    from: #hubDownloader(),
                    using: #huggingFaceTokenizerLoader(),
                    configuration: config
                ) { progress in
                    let pct = Int(progress.fractionCompleted * 100)
                    if pct % 25 == 0 {
                        print("[MLXBridge] Ladowanie: \(pct)%")
                    }
                }
                let weightBytes = max(0, MLX.GPU.snapshot().activeMemory - activeBefore)
                self.stateLock.lock()
                self.llmModels[path] = LoadedLLM(
                    container: container, weightBytes: weightBytes,
                    outputRules: OutputRules.read(from: url))
                let resident = self.llmModels.count
                self.stateLock.unlock()
                success = true
                print("[MLXBridge] Model zaladowany pomyslnie (\(weightBytes / (1024 * 1024)) MB, rezydentnych LLM: \(resident))")
            } catch {
                print("[MLXBridge] Blad ladowania: \(error)")
                success = false
            }
            semaphore.signal()
        }

        semaphore.wait()
        return success
    }

    /// Releases the model loaded from `path` - an LLM, the embedder or the
    /// reranker - and leaves every other resident model untouched.
    public func unloadModel(path: String) {
        print("[MLXBridge] Wyladowywanie modelu: \(path)")
        promptCaches.drop(model: path)
        stateLock.lock()
        llmModels.removeValue(forKey: path)
        if embedderModelPath == path {
            embedderContainer = nil
            embedderModelPath = nil
        }
        if rerankerModelPath == path {
            rerankerContainer = nil
            rerankerModelPath = nil
            rerankProjector = nil
            rerankModelDir = nil
        }
        stateLock.unlock()
        // Freed buffers stay in MLX's cache for reuse; without this a model
        // swap keeps the old model's memory until something else needs it.
        MLX.GPU.clearCache()
    }

    /// Wymusza zaladowanie modelu embeddingow przez EmbedderModelFactory,
    /// niezaleznie od obecnosci `1_Pooling/config.json`. Repo `-mlx` Jina v5
    /// (qwen3 decoder-only) NIE niesie katalogu sentence-transformers, wiec
    /// heurystyka `loadModel` wziela by je za LLM. Deploy zna `category =
    /// embeddings`, wiec wola te sciezke wprost. Pooling fallbackuje na
    /// `Qwen3Model.poolingStrategy = .last` gdy brak 1_Pooling.
    public func loadEmbedderModel(path: String) -> Bool {
        let url = URL(filePath: path)
        guard FileManager.default.fileExists(atPath: path) else {
            print("[MLXBridge] Sciezka embeddera nie istnieje: \(path)")
            return false
        }
        return loadEmbedder(url: url, path: path)
    }

    /// Laduje model embeddingow (sentence-transformers) przez EmbedderModelFactory.
    /// Synchroniczne (blokuje watek wolajacy), jak loadModel.
    ///
    /// A reranker directory (jina-reranker-v3-mlx) additionally ships
    /// `projector.safetensors` - the reranker head, NOT part of the Qwen3
    /// backbone. `EmbedderModelFactory` -> `loadWeights` globs EVERY
    /// `*.safetensors` in the directory and applies them with `verify: [.all]`,
    /// so the projector's `linear1/linear2` keys land on Qwen3Model and blow up
    /// with `unhandledKeys`. When a projector is present we load the embedder
    /// from a temporary directory of symlinks that excludes it into the SEPARATE
    /// `rerankerContainer`/`rerankerModelPath` (so a concurrently deployed
    /// embedder cannot clobber it); the backbone weights (`model.safetensors`)
    /// load cleanly and `RerankEngine.loadProjector` still reads
    /// `projector.safetensors` from the ORIGINAL model directory (via
    /// `rerankerModelPath`, which stays the original `path`). Plain embedder repos
    /// (jina-embed-mlx) have no projector and load into `embedderContainer`,
    /// so that path is untouched.
    private func loadEmbedder(url: URL, path: String) -> Bool {
        print("[MLXBridge] Ladowanie modelu embeddingow: \(path)")

        // Directory the factory actually reads from. Defaults to the model dir;
        // for a reranker it becomes a filtered symlink mirror without the
        // projector. Cleaned up after loading (weights are in memory by then).
        var loadURL = url
        var scratchDir: URL? = nil
        let projectorURL = url.appending(component: "projector.safetensors")
        let isReranker = FileManager.default.fileExists(atPath: projectorURL.path)
        if isReranker {
            do {
                let filtered = try makeProjectorFreeMirror(of: url)
                loadURL = filtered
                scratchDir = filtered
                print("[MLXBridge] Wykryto reranker (projector.safetensors) - ladowanie backbone bez projektora")
            } catch {
                print("[MLXBridge] Blad przygotowania katalogu bez projektora: \(error)")
                return false
            }
        }
        defer {
            if let scratchDir {
                try? FileManager.default.removeItem(at: scratchDir)
            }
        }

        let semaphore = DispatchSemaphore(value: 0)
        var success = false
        Task {
            do {
                let config = ModelConfiguration(directory: loadURL)
                let container = try await EmbedderModelFactory.shared.loadContainer(
                    from: #hubDownloader(),
                    using: #huggingFaceTokenizerLoader(),
                    configuration: config
                ) { progress in
                    let pct = Int(progress.fractionCompleted * 100)
                    if pct % 25 == 0 {
                        print("[MLXBridge] Ladowanie embeddera: \(pct)%")
                    }
                }
                if isReranker {
                    // Reranker backbone lands in its OWN container/path so a
                    // concurrently deployed embedder cannot clobber it. Keep the
                    // ORIGINAL model dir (with projector.safetensors) for
                    // RerankEngine.loadProjector, not the filtered mirror.
                    self.rerankerContainer = container
                    self.rerankerModelPath = path
                } else {
                    self.embedderContainer = container
                    self.embedderModelPath = path
                }
                success = true
                print("[MLXBridge] Model embeddingow zaladowany")
            } catch {
                print("[MLXBridge] Blad ladowania embeddera: \(error)")
                success = false
            }
            semaphore.signal()
        }
        semaphore.wait()
        return success
    }

    /// Builds a temporary directory that symlinks every top-level entry of
    /// `modelDir` EXCEPT `projector.safetensors`, so `EmbedderModelFactory`
    /// (which globs `*.safetensors`) never pulls the reranker head into the
    /// backbone weights. Symlinks are cheap and cover config.json,
    /// tokenizer files, `1_Pooling/`, `model.safetensors` and its index. Throws
    /// on any filesystem error so the caller can fail the load loudly.
    private func makeProjectorFreeMirror(of modelDir: URL) throws -> URL {
        let fm = FileManager.default
        let mirror = fm.temporaryDirectory.appending(
            component: "tf-reranker-\(UUID().uuidString)")
        try fm.createDirectory(at: mirror, withIntermediateDirectories: true)

        let entries = try fm.contentsOfDirectory(
            at: modelDir, includingPropertiesForKeys: nil)
        for entry in entries {
            if entry.lastPathComponent == "projector.safetensors" { continue }
            let link = mirror.appending(component: entry.lastPathComponent)
            try fm.createSymbolicLink(at: link, withDestinationURL: entry)
        }
        return mirror
    }

    /// Liczy embedding dla jednego tekstu. Zwraca wektor floatow albo nil.
    /// Pooling (mean/last/cls) i L2-normalizacja sa wyznaczane z 1_Pooling
    /// config modelu - dla jina-embeddings-v5 to last-token + normalize.
    public func embed(text: String) -> [Float]? {
        guard let container = embedderContainer else {
            print("[MLXBridge] Brak zaladowanego modelu embeddingow")
            return nil
        }
        let semaphore = DispatchSemaphore(value: 0)
        var result: [Float]? = nil
        Task {
            do {
                let vec = try await container.perform { (ctx: EmbedderModelContext) -> [Float] in
                    let ids = ctx.tokenizer.encode(text: text, addSpecialTokens: true)
                    let input = MLXArray(ids).reshaped([1, ids.count])
                    let mask = MLXArray.ones([1, ids.count])
                    let output = ctx.model(
                        input, positionIds: nil, tokenTypeIds: nil, attentionMask: mask)
                    let pooled = ctx.pooling(output, mask: mask, normalize: true)
                    pooled.eval()
                    return pooled.asArray(Float.self)
                }
                result = vec
            } catch {
                print("[MLXBridge] Blad embed: \(error)")
                result = nil
            }
            semaphore.signal()
        }
        semaphore.wait()
        return result
    }

    /// Rerankuje dokumenty wzgledem zapytania natywnym jina-reranker-v3.
    /// Uzywa `rerankerContainer` (backbone Qwen3 rerankera, osobny od embeddera)
    /// i lazy-laduje projector z `rerankerModelPath`. Zwraca wektor
    /// wynikow cosine per dokument w KOLEJNOSCI WEJSCIOWEJ (sortowanie robi
    /// rdzen), albo nil przy bledzie.
    public func rerank(query: String, documents: [String]) -> [Float]? {
        guard let container = rerankerContainer else {
            print("[MLXBridge] Brak zaladowanego modelu rerankera")
            return nil
        }
        guard let dir = rerankerModelPath else {
            print("[MLXBridge] Brak sciezki modelu rerankera")
            return nil
        }
        if documents.isEmpty { return [] }

        // Lazy-load projektora (raz na model). Przeladuj gdy zmienil sie katalog.
        if rerankProjector == nil || rerankModelDir != dir {
            do {
                rerankProjector = try RerankEngine.loadProjector(modelDir: dir)
                rerankModelDir = dir
            } catch {
                print("[MLXBridge] Blad ladowania projektora rerankera: \(error)")
                return nil
            }
        }
        guard let projector = rerankProjector else { return nil }

        let semaphore = DispatchSemaphore(value: 0)
        var result: [Float]? = nil
        Task {
            do {
                let scores = try await container.perform {
                    (ctx: EmbedderModelContext) -> [Float] in
                    try RerankEngine.computeScores(
                        context: ctx,
                        projector: projector,
                        query: query,
                        documents: documents)
                }
                result = scores
            } catch {
                print("[MLXBridge] Blad rerank: \(error)")
                result = nil
            }
            semaphore.signal()
        }
        semaphore.wait()
        return result
    }

    /// Generuje tekst z callbackiem na każdy token. Synchroniczne.
    /// Zwraca kod: 0=OK, -1=blad generyczny, -10=brak pamieci/przekroczony
    /// kontekst (guard przerwal zanim doszlo do OOM). maxContextTokens=0 i
    /// memoryBudgetMB=0 wylaczaja odpowiednie limity (zachowanie jak wczesniej).
    public func generate(
        modelPath: String,
        prompt: String,
        maxTokens: Int,
        temperature: Float,
        topP: Float,
        topK: Int,
        repeatPenalty: Float,
        maxContextTokens: Int,
        memoryBudgetMB: Int,
        // (text, isFinal, promptTokens, completionTokens, prefillTps, decodeTps).
        // Liczniki i prędkości faz są niezerowe tylko na finalnym wywołaniu
        // (isFinal=true). prefillTps/decodeTps pochodzą z realnych pomiarów MLX
        // (GenerateCompletionInfo), nie z wall-clock TTFT.
        tokenCallback: @escaping (String, Bool, Int, Int, Double, Double) -> Void
    ) -> Int32 {
        // Queue behind a running generation BEFORE resolving the model, so
        // the foreign-memory figure below describes this generation's turn.
        generationLock.lock()
        defer { generationLock.unlock() }

        stateLock.lock()
        let loaded = llmModels[modelPath]
        let foreignBytes = llmModels
            .filter { $0.key != modelPath }
            .reduce(0) { $0 + $1.value.weightBytes }
        stateLock.unlock()
        guard let container = loaded?.container, let outputRules = loaded?.outputRules else {
            print("[MLXBridge] Model nie jest zaladowany: \(modelPath)")
            return -1
        }

        print("[MLXBridge] Generowanie: max_tokens=\(maxTokens), temp=\(temperature), topP=\(topP), topK=\(topK), repeatPenalty=\(repeatPenalty), maxCtx=\(maxContextTokens), budgetMB=\(memoryBudgetMB)")
        print("[MLXBridge] Prompt (\(prompt.count) znakow): \(prompt.prefix(200))")

        // Limit pamieci MLX z relaxed:true: pozwala MLX zwalniac cache/eviction
        // zamiast wywalac caly proces (natywny abort/trap) przy przekroczeniu
        // budzetu. Przy wspolrezydencji wielu modeli MLX (np. whisper STT + LLM)
        // suma wag + KV moze przekroczyc budzet - relaxed:false ubilby proces.
        // Budzet egzekwuje czysto miekki straznik snapshotu w callbacku tokenow
        // (zwraca .stop -> kod -10), wiec nie potrzebujemy twardego trapa.
        //
        // The budget belongs to THIS model, while MLX's limit and snapshot are
        // process-global, so the weights of the other resident LLMs are added
        // on top: otherwise a second resident model would eat the first one's
        // budget and every generation would stop with "out of memory".
        let budgetBytes = memoryBudgetMB > 0 ? memoryBudgetMB * 1024 * 1024 + foreignBytes : 0
        if budgetBytes > 0 {
            MLX.GPU.set(memoryLimit: budgetBytes, relaxed: true)
        }

        let semaphore = DispatchSemaphore(value: 0)
        var resultCode: Int32 = -1

        // The penalty is the caller's (service `default_repeat_penalty`), off at
        // 1.0: applied to every model it cut JSON lists short (quotes and
        // braces recur within the window) and broke inflected words apart.
        let parameters = GenerateParameters(
            temperature: temperature,
            topP: topP,
            topK: topK,
            repetitionPenalty: repeatPenalty > 0 && repeatPenalty != 1 ? repeatPenalty : nil,
            repetitionContextSize: 20
        )

        Task {
            do {
                let counts = try await container.perform { context in
                    // Prompt juz jest sformatowany przez Rust (ChatML lub Mistral).
                    let tokenIds = context.tokenizer.encode(text: prompt)
                    // Sam prompt przekracza budzet kontekstu -> odmow zadania
                    // czysto, zanim cokolwiek policzymy.
                    if maxContextTokens > 0 && tokenIds.count > maxContextTokens {
                        throw MLXContextBudgetExceeded()
                    }
                    let promptCount = tokenIds.count
                    // Caches of earlier prompts count against the same memory
                    // budget as this generation; they go first when it is tight.
                    if budgetBytes > 0 {
                        let snap = MLX.GPU.snapshot()
                        if (snap.activeMemory + snap.cacheMemory) * 5 > budgetBytes * 4 {
                            promptCaches.dropAll()
                            MLX.GPU.clearCache()
                        }
                    }
                    var cache: [any MLXLMCommon.KVCache]
                    var sharedCount = 0
                    switch promptCaches.lookup(model: modelPath, tokens: tokenIds) {
                    case .hit(let stored, let shared):
                        cache = stored
                        sharedCount = shared
                    case .checkpoint(let shared):
                        // Evaluate the shared beginning alone and keep a copy:
                        // the next prompt that starts with it continues from
                        // there instead of from nothing.
                        cache = try context.model.newCache(parameters: nil)
                        _ = try TokenIterator(
                            input: LMInput(tokens: MLXArray(Array(tokenIds[..<shared]))),
                            model: context.model, cache: cache, processor: nil,
                            sampler: parameters.sampler())
                        if cache.first?.offset == shared {
                            promptCaches.put(
                                model: modelPath, tokens: Array(tokenIds[..<shared]),
                                cache: cache.map { $0.copy() })
                            sharedCount = shared
                        } else {
                            cache = try context.model.newCache(parameters: nil)
                        }
                    case .miss:
                        cache = try context.model.newCache(parameters: nil)
                    }
                    let inputTokens = MLXArray(Array(tokenIds[sharedCount...]))
                    let input = LMInput(tokens: inputTokens)

                    // The last one is how Gemma hands the turn over after a tool
                    // call; past it the model would write the tool's answer itself.
                    let stopStrings = ["<|im_end|>", "<|endoftext|>", "</s>", "<turn|>", "<|tool_response>"]

                    // Flaga OOM w scope `perform` (jak `lastOutput`) - unika
                    // mutacji zmiennej func-scope w @Sendable token-closure.
                    var lastOutput = ""
                    let startsInReasoning = outputRules.opensReasoning(prompt: prompt)
                    var memExceeded = false
                    // Licznik wygenerowanych tokenow (perform-scope, jak lastOutput)
                    // - mutowany w @Sendable token-closure, zwracany na koncu.
                    var genCount = 0
                    let sampler = RecordingSampler(base: parameters.sampler())
                    let processor: LogitProcessor? =
                        outputRules.suppressedTokens.isEmpty
                        ? parameters.processor()
                        : SuppressTokensProcessor(
                            base: parameters.processor(), tokens: outputRules.suppressedTokens)
                    let iterator = try TokenIterator(
                        input: input, model: context.model, cache: cache, processor: processor,
                        sampler: sampler)
                    let info = MLXLMCommon.generate(
                        input: input, context: context, iterator: iterator
                    ) { tokens in
                        // Guard pamieci: przerwij czysto zanim MLX zrobi OOM.
                        if budgetBytes > 0 {
                            let snap = MLX.GPU.snapshot()
                            if snap.activeMemory + snap.cacheMemory > budgetBytes {
                                memExceeded = true
                                return .stop
                            }
                        }
                        // Inkrementalny dekod - emituj tylko nowy fragment.
                        let fullText = outputRules.answer(
                            in: context.tokenizer.decode(tokenIds: tokens),
                            startsInReasoning: startsInReasoning)
                        if fullText.count > lastOutput.count {
                            let newPart = String(fullText.dropFirst(lastOutput.count))
                            tokenCallback(newPart, false, 0, 0, 0, 0)
                        }
                        lastOutput = fullText
                        genCount = tokens.count

                        for stop in stopStrings {
                            if fullText.contains(stop) {
                                return .stop
                            }
                        }
                        // Cap kontekstu wyliczony z budzetu pamieci (prompt+gen).
                        if maxContextTokens > 0 && promptCount + tokens.count >= maxContextTokens {
                            return .stop
                        }
                        return tokens.count >= maxTokens ? .stop : .more
                    }
                    if memExceeded {
                        promptCaches.dropAll()
                        throw MLXContextBudgetExceeded()
                    }
                    // The cache now holds the prompt and the answer, and is kept
                    // as it stands with exactly those tokens: a request that
                    // continues this exchange starts after them, and one that
                    // departs earlier rewinds the cache, where its kind allows
                    // (a sliding-window layer past its window cannot rewind).
                    // Every sampled token but the last was fed back into the
                    // cache; the callback above sees fewer (it never gets the
                    // end-of-turn token), so the sampler is the record.
                    let fed = sampler.tokens().dropLast()
                    if (cache.first?.offset ?? 0) == promptCount + fed.count {
                        promptCaches.put(model: modelPath, tokens: tokenIds + fed, cache: cache)
                    }
                    print("[MLXBridge] Prompt cache: \(sharedCount) of \(promptCount) prompt tokens reused")
                    // Realne prędkości faz z MLX: promptTokensPerSecond = prefill,
                    // tokensPerSecond = decode. Dużo dokładniejsze niż wall-clock.
                    return (promptCount, genCount, info.promptTokensPerSecond, info.tokensPerSecond)
                }

                tokenCallback("", true, counts.0, counts.1, counts.2, counts.3)
                resultCode = 0
                print("[MLXBridge] Generowanie zakonczone: \(URL(filePath: modelPath).lastPathComponent) prompt=\(counts.0) tok, prefill=\(Int(counts.2)) tok/s, wygenerowano=\(counts.1) tok, decode=\(Int(counts.3)) tok/s")
            } catch {
                print("[MLXBridge] Blad generowania: \(error)")
                tokenCallback("", true, 0, 0, 0, 0)
                // Przekroczony kontekst albo blad alokacji pod twardym budzetem
                // -> raportuj jako brak pamieci; inne bledy jako generyczne.
                if error is MLXContextBudgetExceeded || budgetBytes > 0 {
                    resultCode = -10
                } else {
                    resultCode = -1
                }
            }
            semaphore.signal()
        }

        semaphore.wait()
        return resultCode
    }

    /// Zwraca JSON z info o modelu zaladowanym z `path`.
    public func modelInfo(path: String) -> String? {
        stateLock.lock()
        let isLoaded = llmModels[path] != nil
        stateLock.unlock()
        guard isLoaded else { return nil }
        let name = URL(filePath: path).lastPathComponent
        let info: [String: Any] = [
            "name": name,
            "path": path,
            "backend": "mlx-swift",
            "loaded": true,
        ]
        if let data = try? JSONSerialization.data(withJSONObject: info),
           let json = String(data: data, encoding: .utf8) {
            return json
        }
        return nil
    }
}

/// Remembers what it sampled, so the tokens a cache holds are known exactly.
private final class RecordingSampler: LogitSampler, @unchecked Sendable {
    private let base: LogitSampler
    private var sampled: [MLXArray] = []

    init(base: LogitSampler) { self.base = base }

    func sample(logits: MLXArray) -> MLXArray {
        let token = base.sample(logits: logits)
        sampled.append(token)
        return token
    }

    func tokens() -> [Int] { sampled.map { $0.item(Int.self) } }
}

/// Prompt caches kept between generations. A request that starts with the
/// tokens of an earlier one (the next turn of a conversation, the next step of
/// an agent's tool loop) evaluates only what follows them. Several are kept per
/// model because agents with different system prompts take turns on one model
/// and each has its own prefix.
private final class PromptCacheStore: @unchecked Sendable {
    private struct Entry {
        let tokens: [Int]
        let cache: [any MLXLMCommon.KVCache]
    }

    /// Model directory -> entries, most recently used last.
    private var entries: [String: [Entry]] = [:]
    private let lock = NSLock()
    private static let maxEntriesPerModel = 6
    /// Below this a shared prefix is a chat template's opening, not a context.
    private static let minSharedTokens = 64

    enum Lookup {
        /// A copy of a stored cache, holding the first `shared` prompt tokens.
        case hit(cache: [any MLXLMCommon.KVCache], shared: Int)
        /// A stored prompt starts with the same `shared` tokens, but its cache
        /// cannot be rewound to them (a sliding-window layer past its window).
        /// The caller evaluates those tokens once and stores the result.
        case checkpoint(shared: Int)
        case miss
    }

    /// Finds the stored prompt sharing the longest beginning with `tokens`.
    /// Entries are never handed out themselves: a generation writes into its
    /// cache, and the stored one has to stay what its tokens say it is.
    func lookup(model: String, tokens: [Int]) -> Lookup {
        lock.lock()
        defer { lock.unlock() }
        guard var list = entries[model], !list.isEmpty else { return .miss }
        var best = (index: -1, shared: 0)
        for (index, entry) in list.enumerated() {
            let limit = min(entry.tokens.count, tokens.count)
            var shared = 0
            while shared < limit && entry.tokens[shared] == tokens[shared] { shared += 1 }
            if shared > best.shared { best = (index, shared) }
        }
        // The model needs at least one token to evaluate.
        let shared = min(best.shared, tokens.count - 1)
        guard best.index >= 0, shared >= Self.minSharedTokens else { return .miss }
        let entry = list.remove(at: best.index)
        list.append(entry)
        entries[model] = list
        let surplus = entry.tokens.count - shared
        guard entry.cache.first?.offset == entry.tokens.count else { return .miss }
        if surplus > 0 && !canTrimPromptCache(entry.cache) { return .checkpoint(shared: shared) }
        let copy = entry.cache.map { $0.copy() }
        guard surplus == 0 || trimPromptCache(copy, numTokens: surplus) == surplus else {
            return .checkpoint(shared: shared)
        }
        return .hit(cache: copy, shared: shared)
    }

    /// Keeps `cache`, which holds exactly `tokens`.
    func put(model: String, tokens: [Int], cache: [any MLXLMCommon.KVCache]) {
        lock.lock()
        defer { lock.unlock() }
        // A prompt this one continues is covered by it; kept, each turn of a
        // tool loop would push another agent's prefix out of the store.
        var list = (entries[model] ?? []).filter { entry in
            !(entry.tokens.count <= tokens.count && tokens.starts(with: entry.tokens))
        }
        list.append(Entry(tokens: tokens, cache: cache))
        if list.count > Self.maxEntriesPerModel {
            list.removeFirst(list.count - Self.maxEntriesPerModel)
        }
        entries[model] = list
    }

    func drop(model: String) {
        lock.lock()
        entries.removeValue(forKey: model)
        lock.unlock()
    }

    func dropAll() {
        lock.lock()
        entries.removeAll()
        lock.unlock()
    }
}

/// Sygnalizuje, ze sam prompt nie miesci sie w limicie kontekstu - mapowane na
/// kod -10 (brak pamieci) przez @_cdecl, zeby Rust dal czysty komunikat.
private struct MLXContextBudgetExceeded: Error {}

// =============================================================================
// C-ABI exports - Rust uzywa ich przez FFI w tentaflow_register_mlx_swift.
// Sygnatury MUSZA pasowac dokladnie do typow w
// tentaflow-core/src/inference/mlx_swift_bridge.rs.
// =============================================================================

/// Zwraca surowy pointer na singleton silnika. Rust przekazuje go jako
/// `context` do każdego z czterech callbacków poniżej.
@_cdecl("MLXBridge_getContext")
public func MLXBridge_getContext() -> UnsafeMutableRawPointer {
    return Unmanaged.passUnretained(MLXBridgeEngine.shared).toOpaque()
}

@_cdecl("MLXBridge_loadModel")
public func MLXBridge_loadModel(
    modelPath: UnsafePointer<CChar>?,
    context: UnsafeMutableRawPointer?
) -> Int32 {
    guard let path = modelPath.flatMap({ String(cString: $0) }),
          let ctx = context else { return -1 }
    let engine = Unmanaged<MLXBridgeEngine>.fromOpaque(ctx).takeUnretainedValue()
    return engine.loadModel(path: path) ? 0 : -1
}

@_cdecl("MLXBridge_loadEmbedder")
public func MLXBridge_loadEmbedder(
    modelPath: UnsafePointer<CChar>?,
    context: UnsafeMutableRawPointer?
) -> Int32 {
    guard let path = modelPath.flatMap({ String(cString: $0) }),
          let ctx = context else { return -1 }
    let engine = Unmanaged<MLXBridgeEngine>.fromOpaque(ctx).takeUnretainedValue()
    return engine.loadEmbedderModel(path: path) ? 0 : -1
}

@_cdecl("MLXBridge_unloadModel")
public func MLXBridge_unloadModel(
    modelPath: UnsafePointer<CChar>?,
    context: UnsafeMutableRawPointer?
) {
    guard let path = modelPath.flatMap({ String(cString: $0) }),
          let ctx = context else { return }
    let engine = Unmanaged<MLXBridgeEngine>.fromOpaque(ctx).takeUnretainedValue()
    engine.unloadModel(path: path)
}

@_cdecl("MLXBridge_generate")
public func MLXBridge_generate(
    modelPath: UnsafePointer<CChar>?,
    prompt: UnsafePointer<CChar>?,
    maxTokens: Int32,
    temperature: Float,
    topP: Float,
    topK: Int32,
    repeatPenalty: Float,
    maxContextTokens: Int32,
    memoryBudgetMB: Int32,
    tokenCallback: (@convention(c) (UnsafePointer<CChar>?, Bool, UInt32, UInt32, Float, Float, UnsafeMutableRawPointer?) -> Void)?,
    callbackContext: UnsafeMutableRawPointer?,
    context: UnsafeMutableRawPointer?
) -> Int32 {
    guard let path = modelPath.flatMap({ String(cString: $0) }),
          let promptStr = prompt.flatMap({ String(cString: $0) }),
          let ctx = context,
          let tokenCb = tokenCallback else { return -1 }

    let engine = Unmanaged<MLXBridgeEngine>.fromOpaque(ctx).takeUnretainedValue()

    return engine.generate(
        modelPath: path,
        prompt: promptStr,
        maxTokens: Int(maxTokens),
        temperature: temperature,
        topP: topP,
        topK: Int(topK),
        repeatPenalty: repeatPenalty,
        maxContextTokens: Int(maxContextTokens),
        memoryBudgetMB: Int(memoryBudgetMB)
    ) { text, isFinal, promptTokens, completionTokens, prefillTps, decodeTps in
        text.withCString { cstr in
            tokenCb(cstr, isFinal, UInt32(promptTokens), UInt32(completionTokens), Float(prefillTps), Float(decodeTps), callbackContext)
        }
    }
}

@_cdecl("MLXBridge_modelInfo")
public func MLXBridge_modelInfo(
    modelPath: UnsafePointer<CChar>?,
    context: UnsafeMutableRawPointer?
) -> UnsafeMutablePointer<CChar>? {
    guard let path = modelPath.flatMap({ String(cString: $0) }),
          let ctx = context else { return nil }
    let engine = Unmanaged<MLXBridgeEngine>.fromOpaque(ctx).takeUnretainedValue()
    guard let json = engine.modelInfo(path: path) else { return nil }
    // strdup() alokuje przez malloc - Rust zwolni przez libc free().
    return strdup(json)
}

/// Liczy embedding dla jednego tekstu. Zwraca bufor `Float` zaalokowany przez
/// malloc (Rust zwalnia go przez libc free()) i zapisuje dlugosc do `outLen`.
/// NULL = blad. Sygnatura MUSI pasowac do `EmbedFn` w mlx_swift_bridge.rs.
@_cdecl("MLXBridge_embed")
public func MLXBridge_embed(
    text: UnsafePointer<CChar>?,
    outLen: UnsafeMutablePointer<Int32>?,
    context: UnsafeMutableRawPointer?
) -> UnsafeMutablePointer<Float>? {
    guard let textStr = text.flatMap({ String(cString: $0) }),
          let ctx = context else { return nil }
    let engine = Unmanaged<MLXBridgeEngine>.fromOpaque(ctx).takeUnretainedValue()
    // `outLen = -1` with NULL means the slot is empty, which the core treats as
    // a backend that is not ready yet rather than as a failed embedding. Must
    // match `EMBED_NOT_LOADED` in mlx_swift_bridge.rs.
    guard engine.hasEmbedder else {
        outLen?.pointee = -1
        return nil
    }
    guard let vec = engine.embed(text: textStr), !vec.isEmpty else { return nil }

    let bytes = vec.count * MemoryLayout<Float>.stride
    guard let raw = malloc(bytes) else { return nil }
    let fptr = raw.assumingMemoryBound(to: Float.self)
    vec.withUnsafeBufferPointer { src in
        fptr.update(from: src.baseAddress!, count: vec.count)
    }
    outLen?.pointee = Int32(vec.count)
    return fptr
}

/// Rerankuje dokumenty wzgledem zapytania. `docsJson` to JSON tablica stringow.
/// Zwraca bufor `Float` (score per dokument, kolejnosc wejsciowa) zaalokowany
/// przez malloc (Rust zwalnia przez libc free()) i zapisuje dlugosc do `outLen`.
/// NULL = blad. Kolejnosc scores == kolejnosc dokumentow w `docsJson`.
@_cdecl("MLXBridge_rerank")
public func MLXBridge_rerank(
    query: UnsafePointer<CChar>?,
    docsJson: UnsafePointer<CChar>?,
    outLen: UnsafeMutablePointer<Int32>?,
    context: UnsafeMutableRawPointer?
) -> UnsafeMutablePointer<Float>? {
    guard let queryStr = query.flatMap({ String(cString: $0) }),
          let docsStr = docsJson.flatMap({ String(cString: $0) }),
          let ctx = context else { return nil }

    guard let docsData = docsStr.data(using: .utf8),
          let documents = try? JSONDecoder().decode([String].self, from: docsData)
    else {
        print("[MLXBridge] MLXBridge_rerank: nieprawidlowy JSON dokumentow")
        return nil
    }

    let engine = Unmanaged<MLXBridgeEngine>.fromOpaque(ctx).takeUnretainedValue()
    guard let scores = engine.rerank(query: queryStr, documents: documents) else {
        return nil
    }

    // Pusta lista dokumentow -> pusty wynik (nie blad). Rust musi obsluzyc len=0.
    outLen?.pointee = Int32(scores.count)
    let bytes = max(scores.count, 1) * MemoryLayout<Float>.stride
    guard let raw = malloc(bytes) else { return nil }
    let fptr = raw.assumingMemoryBound(to: Float.self)
    scores.withUnsafeBufferPointer { src in
        if let base = src.baseAddress {
            fptr.update(from: base, count: scores.count)
        }
    }
    return fptr
}
