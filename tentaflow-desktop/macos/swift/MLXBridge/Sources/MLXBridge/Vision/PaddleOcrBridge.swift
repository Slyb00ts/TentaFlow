// =============================================================================
// Plik: PaddleOcrBridge.swift
// Opis: Most cdecl do PaddleOCR-VL (vendored w PaddleOCR/) - parsing dokumentow
//       na MLX: OCR + struktura tabel + wzory + wykresy. Zadanie wybiera tryb
//       (ocr/table/formula/chart). Cdecl `MLXPaddleOCR_*` jest niezalezny od
//       LLM/Embed w MLXBridge - wlasny singleton pipeline'u. Rust laduje go przez
//       libloading z libMLXBridge.dylib (jak MLXAppleOCR / MLXBridge_embed).
// =============================================================================

import CoreImage
import Foundation
import MLX

/// Why a model was not loaded or a page not read. Only the number leaves this file, and the log
/// gets the name of the case: the text of an error holds paths of the machine. The words for each
/// number are in `tentaflow-core/src/vision/paddle_ocr_mlx.rs`.
enum PaddleOcrFailure: Int32, Error {
    case noModel = -1
    case unreadableImage = -2
    case unknownTask = -3
    case gpuTimeout = -4
    case gpuOutOfMemory = -5
    case engine = -6
    case nulInText = -7
    case modelFiles = -8
    case loadTimeout = -9

    /// MLX reports every error as text, in which only the name Metal gives a failure is fixed.
    /// `unknown` stands for an error that says nothing more.
    fileprivate init(_ error: any Error, unknown: PaddleOcrFailure) {
        switch error {
        case let failure as PaddleOcrFailure:
            self = failure
        case PaddleOCRVLError.imageLoadFailed:
            self = .unreadableImage
        case MLXError.caught(let text):
            if text.contains("kIOGPUCommandBufferCallbackErrorTimeout") {
                self = .gpuTimeout
            } else if text.contains("kIOGPUCommandBufferCallbackErrorOutOfMemory") {
                self = .gpuOutOfMemory
            } else {
                self = .engine
            }
        default:
            self = unknown
        }
    }
}

/// Result that a load hands over to the thread waiting for it.
private final class PipelineLoad: @unchecked Sendable {
    var result: Result<PaddleOCRVLPipeline, any Error>?
}

/// Singleton trzymajacy zaladowany pipeline PaddleOCR-VL. `recognize` jest
/// synchroniczny i liczony na watku wolajacym (Rust woła go w spawn_blocking).
/// Rust oddaje strony i ladowania po kolei; `unload` moze przyjsc w trakcie
/// strony, dlatego strona trzyma wlasna referencje do pipeline'u.
public final class PaddleOcrBridgeEngine: @unchecked Sendable {
    public static let shared = PaddleOcrBridgeEngine()

    private let lock = NSLock()
    private var pipeline: PaddleOCRVLPipeline?

    private init() {
        // Every token of a page enlarges the KV cache, and without a limit MLX keeps each of the
        // outgrown buffers. The same limit as in MLXBridgeEngine, which may never be created here.
        Memory.cacheLimit = 256 * 1024 * 1024
        // Odbuforuj stdout - printy [PaddleOCR] z dylibu (non-TTY) inaczej
        // siedza w buforze i nie pojawiaja sie w logu serwera az do flushu.
        setvbuf(stdout, nil, _IONBF, 0)
    }

    /// Maksymalny czas ladowania modelu (s). Po przekroczeniu zwracamy czysty
    /// blad zamiast blokowac watek deployu w nieskonczonosc (anty-hang).
    private static let loadTimeoutSec: Int = 300

    /// Laduje model z katalogu. Synchroniczne (blokuje watek wolajacy).
    public func load(path: String) throws {
        print("[PaddleOCR] Ladowanie modelu"); fflush(stdout)
        let semaphore = DispatchSemaphore(value: 0)
        let load = PipelineLoad()
        Task {
            do {
                load.result = .success(
                    try await withError {
                        try await PaddleOCRVLPipeline(modelPath: path)
                    })
            } catch {
                load.result = .failure(error)
            }
            semaphore.signal()
        }
        // A load that ends later releases its weights with `load`: nobody publishes them.
        guard semaphore.wait(timeout: .now() + .seconds(Self.loadTimeoutSec)) == .success,
            let result = load.result
        else {
            throw PaddleOcrFailure.loadTimeout
        }
        let pipeline = try result.get()
        lock.withLock { self.pipeline = pipeline }
        print("[PaddleOCR] Model zaladowany"); fflush(stdout)
    }

    public func unload() {
        lock.withLock { pipeline = nil }
        Memory.clearCache()
    }

    /// Rozpoznaje obraz (PNG/JPEG) dla zadanego zadania. Zwraca wynik razem z tym,
    /// czy model sam skonczyl tekst (dla `table` to struktura HTML/markdown, dla
    /// `formula` LaTeX).
    public func recognize(imageData: Data, task: String, maxTokens: Int) throws -> GenerationResult {
        guard let pipeline = lock.withLock({ pipeline }) else { throw PaddleOcrFailure.noModel }
        guard let image = CIImage(data: imageData) else { throw PaddleOcrFailure.unreadableImage }
        guard let task = PaddleOCRTask(rawValue: task) else { throw PaddleOcrFailure.unknownTask }
        defer { Memory.clearCache() }
        let result = try pipeline.recognize(image: image, task: task, maxTokens: maxTokens)
        // A C string would end at a NUL and pass for the whole page.
        guard !result.text.utf8.contains(0) else { throw PaddleOcrFailure.nulInText }
        return result
    }
}

// =============================================================================
// C-ABI exports - Rust uzywa ich przez libloading (inference-mlx-ocr).
// =============================================================================

/// Laduje model z katalogu. Zwraca 0 albo kod `PaddleOcrFailure`.
@_cdecl("MLXPaddleOCR_load")
public func MLXPaddleOCR_load(modelPath: UnsafePointer<CChar>?) -> Int32 {
    do {
        guard let modelPath else { throw PaddleOcrFailure.modelFiles }
        try PaddleOcrBridgeEngine.shared.load(path: String(cString: modelPath))
        return 0
    } catch {
        let failure = PaddleOcrFailure(error, unknown: .modelFiles)
        print("[PaddleOCR] Model niezaladowany: \(failure)"); fflush(stdout)
        return failure.rawValue
    }
}

@_cdecl("MLXPaddleOCR_unload")
public func MLXPaddleOCR_unload() {
    PaddleOcrBridgeEngine.shared.unload()
}

/// Rozpoznaje obraz. `task` = "ocr"|"table"|"formula"|"chart". Zwraca C string
/// (malloc - Rust zwalnia przez libc free) albo NULL przy bledzie. `outcome`
/// wskazuje trzy i32: jak skonczyl sie tekst (1 - model sam go skonczyl, 2 -
/// uciety na `maxTokens`, przy NULL kod `PaddleOcrFailure`), tokeny promptu,
/// tokeny odpowiedzi. Uklad czyta `tentaflow-core/src/vision/paddle_ocr_mlx.rs`.
@_cdecl("MLXPaddleOCR_recognize")
public func MLXPaddleOCR_recognize(
    imageBytes: UnsafePointer<UInt8>?,
    imageLen: Int32,
    task: UnsafePointer<CChar>?,
    maxTokens: Int32,
    outcome: UnsafeMutablePointer<Int32>?
) -> UnsafeMutablePointer<CChar>? {
    guard let outcome else { return nil }
    do {
        guard let imageBytes, imageLen > 0 else { throw PaddleOcrFailure.unreadableImage }
        guard let task else { throw PaddleOcrFailure.unknownTask }
        let result = try PaddleOcrBridgeEngine.shared.recognize(
            imageData: Data(bytes: imageBytes, count: Int(imageLen)),
            task: String(cString: task), maxTokens: Int(maxTokens))
        outcome[0] = result.finished ? 1 : 2
        outcome[1] = Int32(clamping: result.promptTokenCount)
        outcome[2] = Int32(clamping: result.tokenCount)
        // strdup() alokuje przez malloc - Rust zwolni przez libc free().
        return strdup(result.text)
    } catch {
        let failure = PaddleOcrFailure(error, unknown: .engine)
        print("[PaddleOCR] Strona nieodczytana: \(failure)")
        outcome[0] = failure.rawValue
        return nil
    }
}
