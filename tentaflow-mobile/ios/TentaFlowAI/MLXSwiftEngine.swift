// =============================================================================
// Plik: MLXSwiftEngine.swift
// Opis: Natywny silnik inferencji MLX na iOS - wrapper na MLXLLM framework.
//       Rejestruje callbacks w Rust core przez FFI.
// =============================================================================

import Foundation
import HuggingFace
import MLX
import MLXHuggingFace
import MLXLLM
import MLXLMCommon
import Tokenizers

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
    /// A phone has little memory beside the model: the conversation in
    /// progress and one other prefix.
    private static let maxEntriesPerModel = 2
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

/// Silnik MLX na iOS - ladowanie modeli i generowanie tekstu
class MLXSwiftEngine: @unchecked Sendable {
    static let shared = MLXSwiftEngine()

    /// One resident LLM. `weightBytes` is what loading it added to MLX's
    /// active memory, so a generation can tell its own model from the others.
    private struct LoadedLLM {
        let container: ModelContainer
        let weightBytes: Int
    }

    /// Resident LLMs keyed by model directory. Guarded by `stateLock`: loads,
    /// unloads and generations arrive on different Rust threads.
    private var llmModels: [String: LoadedLLM] = [:]
    private let stateLock = NSLock()
    /// One generation at a time across all models: MLX's memory limit is
    /// process-global, and the per-generation guard measures global memory.
    private let generationLock = NSLock()
    private let promptCaches = PromptCacheStore()

    private init() {
        // Ustaw limit cache GPU - maly limit na iOS zeby nie wyczerpac pamieci
        MLX.GPU.set(cacheLimit: 64 * 1024 * 1024)
    }

    /// Rejestruje callbacks w Rust core
    func registerWithRust() {
        // Przekaz function pointers do Rust
        let context = Unmanaged.passUnretained(self).toOpaque()

        let registered = tentaflow_register_mlx_swift(
            MLXBridge_abiVersion(),
            swiftLoadModel,
            swiftUnloadModel,
            swiftGenerate,
            swiftModelInfo,
            context
        )
        if registered {
            print("[MLXSwift] Callbacks zarejestrowane w Rust")
        } else {
            print("[MLXSwift] Rust odrzucil bridge: inna wersja kontraktu C (MLXBridge_abiVersion)")
        }
    }

    /// Laduje model z podanej sciezki
    func loadModel(path: String) -> Bool {
        print("[MLXSwift] Ladowanie modelu: \(path)")

        let url = URL(filePath: path)

        // Sprawdz czy katalog istnieje
        guard FileManager.default.fileExists(atPath: path) else {
            print("[MLXSwift] Sciezka nie istnieje: \(path)")
            return false
        }

        // Zaladuj model synchronicznie (blokuje watek)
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
                    if Int(progress.fractionCompleted * 100) % 25 == 0 {
                        print("[MLXSwift] Ladowanie: \(Int(progress.fractionCompleted * 100))%")
                    }
                }
                let weightBytes = max(0, MLX.GPU.snapshot().activeMemory - activeBefore)
                self.stateLock.lock()
                self.llmModels[path] = LoadedLLM(container: container, weightBytes: weightBytes)
                let resident = self.llmModels.count
                self.stateLock.unlock()
                success = true
                print("[MLXSwift] Model zaladowany pomyslnie (\(weightBytes / (1024 * 1024)) MB, rezydentnych LLM: \(resident))")
            } catch {
                print("[MLXSwift] Blad ladowania: \(error)")
                success = false
            }
            semaphore.signal()
        }

        semaphore.wait()
        return success
    }

    /// Releases the model loaded from `path`; other resident models stay.
    func unloadModel(path: String) {
        print("[MLXSwift] Wyladowywanie modelu: \(path)")
        promptCaches.drop(model: path)
        stateLock.lock()
        llmModels.removeValue(forKey: path)
        stateLock.unlock()
        // Zwolnij globalny MLX GPU cache (zwolnione bufory trzymane do reuse).
        // Bez tego wymiana modeli (residency eviction) zostawia bufory w cache -
        // przy wielokrotnych przeladowaniach pamiec rosnie az do jetsam.
        MLX.GPU.clearCache()
    }

    /// Generuje tekst z callbackiem na kazdy token. Zwraca kod: 0=OK,
    /// 1=OK ale uciete na max_tokens/limicie kontekstu, -1=blad generyczny,
    /// -2=model niezaladowany, -20=wywolujacy odszedl przed prefillem,
    /// -10=brak pamieci/przekroczony kontekst (guard przerwal przed OOM). maxContextTokens=0 / memoryBudgetMB=0 wylaczaja limity.
    func generate(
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
        // Liczniki i predkosci faz sa niezerowe tylko na finalnym wywolaniu
        // (isFinal=true) i pochodza z realnych pomiarow MLX
        // (GenerateCompletionInfo), nie z wall-clock TTFT. Kontrakt musi byc
        // identyczny z macOS MLXBridge - Rust ma jeden typ callbacku dla obu.
        tokenCallback: @escaping (String, Bool, Int, Int, Double, Double) -> Bool
    ) -> Int32 {
        // Queue behind a running generation BEFORE resolving the model, so
        // the foreign-memory figure below describes this generation's turn.
        generationLock.lock()
        defer { generationLock.unlock() }
        // The call may have waited here behind another generation; a caller
        // that left meanwhile answers false and nothing is computed for it.
        if !tokenCallback("", false, 0, 0, 0, 0) {
            print("[MLXSwift] Generowanie pominiete: wywolujacy juz nie czeka")
            return -20
        }

        stateLock.lock()
        let loaded = llmModels[modelPath]
        let foreignBytes = llmModels
            .filter { $0.key != modelPath }
            .reduce(0) { $0 + $1.value.weightBytes }
        stateLock.unlock()
        guard let container = loaded?.container else {
            print("[MLXSwift] Model nie jest zaladowany: \(modelPath)")
            return -2
        }

        print("[MLXSwift] Generowanie: max_tokens=\(maxTokens), temp=\(temperature), topP=\(topP), topK=\(topK), repeatPenalty=\(repeatPenalty), maxCtx=\(maxContextTokens), budgetMB=\(memoryBudgetMB)")
        print("[MLXSwift] Prompt (\(prompt.count) znakow): \(prompt.prefix(200))")

        // Twardy limit pamieci (relaxed:false -> blad zamiast OOM). Na iOS budzet
        // jest znacznie mniejszy niz na Macu.
        // The budget belongs to THIS model, while MLX's limit and snapshot are
        // process-global, so the weights of the other resident LLMs are added.
        let budgetBytes = memoryBudgetMB > 0 ? memoryBudgetMB * 1024 * 1024 + foreignBytes : 0
        if budgetBytes > 0 {
            MLX.GPU.set(memoryLimit: budgetBytes, relaxed: false)
        }

        let semaphore = DispatchSemaphore(value: 0)
        var resultCode: Int32 = -1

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
                    // Prompt juz jest sformatowany przez Rust (ChatML).
                    let tokenIds = context.tokenizer.encode(text: prompt)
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

                    // The last one is how Gemma hands the turn over after a tool call.
                    let stopStrings = ["<|im_end|>", "<|endoftext|>", "</s>", "<turn|>", "<|tool_response>"]

                    // Flaga OOM w scope `perform` (jak `lastOutput`).
                    var lastOutput = ""
                    var memExceeded = false
                    // Licznik wygenerowanych tokenow - mutowany w token-closure,
                    // zwracany na koncu (MLX nie oddaje go w GenerateCompletionInfo).
                    var genCount = 0
                    // Set when the answer ended at max_tokens or at the
                    // context cap, not at an end-of-turn (return code 1).
                    var hitLimit = false
                    let sampler = RecordingSampler(base: parameters.sampler())
                    let iterator = try TokenIterator(
                        input: input, model: context.model, cache: cache,
                        processor: parameters.processor(), sampler: sampler)
                    let info = MLXLMCommon.generate(
                        input: input, context: context, iterator: iterator
                    ) { tokens in
                        if budgetBytes > 0 {
                            let snap = MLX.GPU.snapshot()
                            if snap.activeMemory + snap.cacheMemory > budgetBytes {
                                memExceeded = true
                                return .stop
                            }
                        }
                        let fullText = context.tokenizer.decode(tokenIds: tokens)
                        // false = nobody takes the output any more (the caller
                        // was dropped or stopped reading): stop here instead of
                        // generating into a dead channel up to max_tokens.
                        var consumed = true
                        if fullText.count > lastOutput.count {
                            let newPart = String(fullText.dropFirst(lastOutput.count))
                            consumed = tokenCallback(newPart, false, 0, 0, 0, 0)
                        }
                        lastOutput = fullText
                        genCount = tokens.count
                        if !consumed {
                            return .stop
                        }

                        for stop in stopStrings {
                            if fullText.contains(stop) {
                                return .stop
                            }
                        }
                        if maxContextTokens > 0 && promptCount + tokens.count >= maxContextTokens {
                            hitLimit = true
                            return .stop
                        }
                        if tokens.count >= maxTokens {
                            hitLimit = true
                            return .stop
                        }
                        return .more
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
                    print("[MLXSwift] Prompt cache: \(sharedCount) of \(promptCount) prompt tokens reused")
                    // Realne predkosci faz z MLX: promptTokensPerSecond = prefill,
                    // tokensPerSecond = decode. Dokladniejsze niz wall-clock.
                    return (promptCount, genCount, info.promptTokensPerSecond, info.tokensPerSecond, hitLimit)
                }

                // The final piece carries the counters only; the return code
                // says how the generation ended (1 = cut at the token limit).
                _ = tokenCallback("", true, counts.0, counts.1, counts.2, counts.3)
                resultCode = counts.4 ? 1 : 0
                print("[MLXSwift] Generowanie zakonczone: \(URL(filePath: modelPath).lastPathComponent) prompt=\(counts.0) tok, prefill=\(Int(counts.2)) tok/s, wygenerowano=\(counts.1) tok, decode=\(Int(counts.3)) tok/s")
            } catch {
                print("[MLXSwift] Blad generowania: \(error)")
                // No final piece here: Rust turns the return code into the one
                // terminal token that carries the error.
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

    /// Zwraca JSON z info o modelu zaladowanym z `path`
    func modelInfo(path: String) -> String? {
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

// =============================================================================
// C callbacks - wywolywane z Rust przez FFI
// =============================================================================

/// C callback: zaladuj model
private func swiftLoadModel(modelPath: UnsafePointer<CChar>?, context: UnsafeMutableRawPointer?) -> Int32 {
    guard let path = modelPath.flatMap({ String(cString: $0) }),
          let ctx = context else { return -1 }

    let engine = Unmanaged<MLXSwiftEngine>.fromOpaque(ctx).takeUnretainedValue()
    return engine.loadModel(path: path) ? 0 : -1
}

/// C callback: wyladuj model
private func swiftUnloadModel(modelPath: UnsafePointer<CChar>?, context: UnsafeMutableRawPointer?) {
    guard let path = modelPath.flatMap({ String(cString: $0) }),
          let ctx = context else { return }
    let engine = Unmanaged<MLXSwiftEngine>.fromOpaque(ctx).takeUnretainedValue()
    engine.unloadModel(path: path)
}

/// Version of the C contract with the Rust core (`MLX_BRIDGE_ABI_VERSION` in
/// mlx_swift_bridge.rs). Bump both together on any change to a signature or to
/// the meaning of a return code; the core refuses a bridge of another version.
@_cdecl("MLXBridge_abiVersion")
func MLXBridge_abiVersion() -> UInt32 {
    return 2
}

/// Sygnalizuje prompt przekraczajacy limit kontekstu -> kod -10.
private struct MLXContextBudgetExceeded: Error {}

/// C callback: generuj tekst
private func swiftGenerate(
    modelPath: UnsafePointer<CChar>?,
    prompt: UnsafePointer<CChar>?,
    maxTokens: Int32,
    temperature: Float,
    topP: Float,
    topK: Int32,
    repeatPenalty: Float,
    maxContextTokens: Int32,
    memoryBudgetMB: Int32,
    tokenCallback: (@convention(c) (UnsafePointer<CChar>?, Bool, UInt32, UInt32, Float, Float, UnsafeMutableRawPointer?) -> Bool)?,
    callbackContext: UnsafeMutableRawPointer?,
    context: UnsafeMutableRawPointer?
) -> Int32 {
    guard let path = modelPath.flatMap({ String(cString: $0) }),
          let promptStr = prompt.flatMap({ String(cString: $0) }),
          let ctx = context,
          let tokenCb = tokenCallback else { return -1 }

    let engine = Unmanaged<MLXSwiftEngine>.fromOpaque(ctx).takeUnretainedValue()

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
        // Wywolaj Rust token callback
        text.withCString { cstr in
            tokenCb(cstr, isFinal, UInt32(promptTokens), UInt32(completionTokens), Float(prefillTps), Float(decodeTps), callbackContext)
        }
    }
}

/// C callback: info o modelu
private func swiftModelInfo(modelPath: UnsafePointer<CChar>?, context: UnsafeMutableRawPointer?) -> UnsafeMutablePointer<CChar>? {
    guard let path = modelPath.flatMap({ String(cString: $0) }),
          let ctx = context else { return nil }
    let engine = Unmanaged<MLXSwiftEngine>.fromOpaque(ctx).takeUnretainedValue()

    guard let json = engine.modelInfo(path: path) else { return nil }

    // Alokuj C string - Rust musi go zwolnic przez free()
    return strdup(json)
}
