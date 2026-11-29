// =============================================================================
// Plik: MLXSwiftEngine.swift
// Opis: Natywny silnik inferencji MLX na iOS — wrapper na MLXLLM framework.
//       Rejestruje callbacks w Rust core przez FFI.
// =============================================================================

import Foundation
import HuggingFace
import MLX
import MLXHuggingFace
import MLXLLM
import MLXLMCommon
import Tokenizers

/// Silnik MLX na iOS — ladowanie modeli i generowanie tekstu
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

    private init() {
        // Ustaw limit cache GPU — maly limit na iOS zeby nie wyczerpac pamieci
        MLX.GPU.set(cacheLimit: 64 * 1024 * 1024)
    }

    /// Rejestruje callbacks w Rust core
    func registerWithRust() {
        // Przekaz function pointers do Rust
        let context = Unmanaged.passUnretained(self).toOpaque()

        tentaflow_register_mlx_swift(
            swiftLoadModel,
            swiftUnloadModel,
            swiftGenerate,
            swiftModelInfo,
            context
        )
        print("[MLXSwift] Callbacks zarejestrowane w Rust")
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
        stateLock.lock()
        llmModels.removeValue(forKey: path)
        stateLock.unlock()
        // Zwolnij globalny MLX GPU cache (zwolnione bufory trzymane do reuse).
        // Bez tego wymiana modeli (residency eviction) zostawia bufory w cache —
        // przy wielokrotnych przeladowaniach pamiec rosnie az do jetsam.
        MLX.GPU.clearCache()
    }

    /// Generuje tekst z callbackiem na kazdy token. Zwraca kod: 0=OK,
    /// -1=blad generyczny, -10=brak pamieci/przekroczony kontekst (guard
    /// przerwal przed OOM). maxContextTokens=0 / memoryBudgetMB=0 wylaczaja limity.
    func generate(
        modelPath: String,
        prompt: String,
        maxTokens: Int,
        temperature: Float,
        topP: Float,
        repeatPenalty: Float,
        maxContextTokens: Int,
        memoryBudgetMB: Int,
        // (text, isFinal, promptTokens, completionTokens, prefillTps, decodeTps).
        // Liczniki i predkosci faz sa niezerowe tylko na finalnym wywolaniu
        // (isFinal=true) i pochodza z realnych pomiarow MLX
        // (GenerateCompletionInfo), nie z wall-clock TTFT. Kontrakt musi byc
        // identyczny z macOS MLXBridge — Rust ma jeden typ callbacku dla obu.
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
        guard let container = loaded?.container else {
            print("[MLXSwift] Model nie jest zaladowany: \(modelPath)")
            return -1
        }

        print("[MLXSwift] Generowanie: max_tokens=\(maxTokens), temp=\(temperature), maxCtx=\(maxContextTokens), budgetMB=\(memoryBudgetMB)")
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
                    let inputTokens = MLXArray(tokenIds)
                    let input = LMInput(tokens: inputTokens)

                    let stopStrings = ["<|im_end|>", "<|endoftext|>", "</s>", "<turn|>"]

                    // Flaga OOM w scope `perform` (jak `lastOutput`).
                    var lastOutput = ""
                    var memExceeded = false
                    // Licznik wygenerowanych tokenow — mutowany w token-closure,
                    // zwracany na koncu (MLX nie oddaje go w GenerateCompletionInfo).
                    var genCount = 0
                    let info = try MLXLMCommon.generate(
                        input: input,
                        parameters: parameters,
                        context: context
                    ) { tokens in
                        if budgetBytes > 0 {
                            let snap = MLX.GPU.snapshot()
                            if snap.activeMemory + snap.cacheMemory > budgetBytes {
                                memExceeded = true
                                return .stop
                            }
                        }
                        let fullText = context.tokenizer.decode(tokenIds: tokens)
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
                        if maxContextTokens > 0 && promptCount + tokens.count >= maxContextTokens {
                            return .stop
                        }
                        return tokens.count >= maxTokens ? .stop : .more
                    }
                    if memExceeded { throw MLXContextBudgetExceeded() }
                    // Realne predkosci faz z MLX: promptTokensPerSecond = prefill,
                    // tokensPerSecond = decode. Dokladniejsze niz wall-clock.
                    return (promptCount, genCount, info.promptTokensPerSecond, info.tokensPerSecond)
                }

                tokenCallback("", true, counts.0, counts.1, counts.2, counts.3)
                resultCode = 0
                print("[MLXSwift] Generowanie zakonczone: \(URL(filePath: modelPath).lastPathComponent) prompt=\(counts.0) tok, prefill=\(Int(counts.2)) tok/s, wygenerowano=\(counts.1) tok, decode=\(Int(counts.3)) tok/s")
            } catch {
                print("[MLXSwift] Blad generowania: \(error)")
                tokenCallback("", true, 0, 0, 0, 0)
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
// C callbacks — wywolywane z Rust przez FFI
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

/// Sygnalizuje prompt przekraczajacy limit kontekstu -> kod -10.
private struct MLXContextBudgetExceeded: Error {}

/// C callback: generuj tekst
private func swiftGenerate(
    modelPath: UnsafePointer<CChar>?,
    prompt: UnsafePointer<CChar>?,
    maxTokens: Int32,
    temperature: Float,
    topP: Float,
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

    let engine = Unmanaged<MLXSwiftEngine>.fromOpaque(ctx).takeUnretainedValue()

    return engine.generate(
        modelPath: path,
        prompt: promptStr,
        maxTokens: Int(maxTokens),
        temperature: temperature,
        topP: topP,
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

    // Alokuj C string — Rust musi go zwolnic przez free()
    return strdup(json)
}
