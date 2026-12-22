import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MLX

public enum ProcessingMode: String, CaseIterable, Sendable {
    case base
    case dynamic

    public var imageSize: Int {
        switch self {
        case .base: return 448
        case .dynamic: return 448
        }
    }

    public var dynamicResolution: Bool {
        switch self {
        case .dynamic: return true
        default: return false
        }
    }
}

public struct ProcessedImages: Sendable {
    public let pixelValues: MLXArray   // [1, H, W, 3] znormalizowany obraz
    public let width: Int
    public let height: Int
    public let gridH: Int              // H / patch
    public let gridW: Int              // W / patch
    public let numImageTokens: Int     // (gridH/merge) * (gridW/merge)

    public init(pixelValues: MLXArray, width: Int, height: Int, gridH: Int, gridW: Int, numImageTokens: Int) {
        self.pixelValues = pixelValues
        self.width = width
        self.height = height
        self.gridH = gridH
        self.gridW = gridW
        self.numImageTokens = numImageTokens
    }
}

public struct BatchProcessedImages: Sendable {
    public let items: [ProcessedImages]

    public var batchSize: Int { items.count }

    public var maxNumImageTokens: Int {
        items.map { $0.numImageTokens }.max() ?? 0
    }

    public var canBatchVision: Bool {
        guard let first = items.first else { return false }
        return items.allSatisfy { $0.numImageTokens == first.numImageTokens }
    }

    public func stackedPixelValues() -> MLXArray {
        let views = items.map { $0.pixelValues.squeezed(axis: 0) }
        return MLX.stacked(views, axis: 0)
    }
}

public struct PaddleOCRVLImageProcessor {
    public static let mergeSize: Int = 2

    public let imageSize: Int
    public let dynamicResolution: Bool
    public let patchSize: Int
    public let preprocessor: PaddleOCRVLPreprocessorConfig

    private let context = CIContext()

    public init(
        imageSize: Int = 448,
        dynamicResolution: Bool = false,
        patchSize: Int = 14,
        preprocessor: PaddleOCRVLPreprocessorConfig = PaddleOCRVLPreprocessorConfig()
    ) {
        self.imageSize = imageSize
        self.dynamicResolution = dynamicResolution
        self.patchSize = patchSize
        self.preprocessor = preprocessor
    }

    public init(
        mode: ProcessingMode,
        preprocessor: PaddleOCRVLPreprocessorConfig = PaddleOCRVLPreprocessorConfig()
    ) {
        self.init(
            imageSize: mode.imageSize,
            dynamicResolution: mode.dynamicResolution,
            preprocessor: preprocessor
        )
    }

    public func process(imageAt path: String) throws -> ProcessedImages {
        let url = URL(fileURLWithPath: path)
        return try process(imageAt: url)
    }

    public func process(imageAt url: URL) throws -> ProcessedImages {
        guard let ciImage = CIImage(contentsOf: url) else {
            throw PaddleOCRVLError.imageLoadFailed(url.path)
        }
        return try process(ciImage)
    }

    public func process(_ image: CIImage) throws -> ProcessedImages {
        let originalWidth = Int(image.extent.width)
        let originalHeight = Int(image.extent.height)

        let (targetWidth, targetHeight) = try smartResize(width: originalWidth, height: originalHeight)
        let targetSize = CGSize(width: CGFloat(targetWidth), height: CGFloat(targetHeight))
        // Rendered as it is, a transparent background is black, and black print on it is gone.
        let onPaper = image.composited(over: CIImage(color: .white).cropped(to: image.extent))
        let resizedImage = resizeDirectly(onPaper, to: targetSize)
        let pixelValues = normalizeAndConvert(resizedImage)

        let gridH = targetHeight / patchSize
        let gridW = targetWidth / patchSize
        let m = Self.mergeSize
        let numImageTokens = (gridH / m) * (gridW / m)

        return ProcessedImages(
            pixelValues: pixelValues,
            width: targetWidth,
            height: targetHeight,
            gridH: gridH,
            gridW: gridW,
            numImageTokens: numImageTokens
        )
    }

    /// Resize aspect-preserving do wielokrotnosci patch*merge (28), z liczba pikseli w
    /// granicach modelu - port `smart_resize` z image_processing_paddleocr_vl.py.
    /// Gwarantuje gridH/gridW parzyste (warunek spatial-merge 2x2).
    private func smartResize(width: Int, height: Int) throws -> (Int, Int) {
        guard width > 0, height > 0 else {
            throw PaddleOCRVLError.imageLoadFailed("empty image")
        }
        let factor = Double(patchSize * Self.mergeSize)  // 28
        var w = Double(width)
        var h = Double(height)
        if h < factor {
            w = (w * factor / h).rounded(.toNearestOrEven)
            h = factor
        }
        if w < factor {
            h = (h * factor / w).rounded(.toNearestOrEven)
            w = factor
        }
        guard max(w, h) / min(w, h) <= 200 else {
            throw PaddleOCRVLError.imageLoadFailed("the sides differ more than 200 times")
        }

        let (minPixels, maxPixels) = (Double(preprocessor.minPixels), Double(preprocessor.maxPixels))
        var newWidth = (w / factor).rounded(.toNearestOrEven) * factor
        var newHeight = (h / factor).rounded(.toNearestOrEven) * factor
        if newWidth * newHeight > maxPixels {
            let beta = sqrt(w * h / maxPixels)
            newWidth = (w / beta / factor).rounded(.down) * factor
            newHeight = (h / beta / factor).rounded(.down) * factor
        } else if newWidth * newHeight < minPixels {
            let beta = sqrt(minPixels / (w * h))
            newWidth = (w * beta / factor).rounded(.up) * factor
            newHeight = (h * beta / factor).rounded(.up) * factor
        }
        return (Int(newWidth), Int(newHeight))
    }

    private func resizeWithPadding(_ image: CIImage, to size: CGSize) -> CIImage {
        let originalWidth = image.extent.width
        let originalHeight = image.extent.height

        let scaleX = size.width / originalWidth
        let scaleY = size.height / originalHeight
        let scale = min(scaleX, scaleY)

        let scaledWidth = originalWidth * scale
        let scaledHeight = originalHeight * scale

        let scaleTransform = CGAffineTransform(scaleX: scale, y: scale)
        var scaledImage = image.transformed(by: scaleTransform)

        let padX = (size.width - scaledWidth) / 2
        let padY = (size.height - scaledHeight) / 2

        let translateTransform = CGAffineTransform(translationX: padX, y: padY)
        scaledImage = scaledImage.transformed(by: translateTransform)

        let fillColor = CIColor(red: 0.0, green: 0.0, blue: 0.0, alpha: 1.0)
        let backgroundRect = CGRect(origin: .zero, size: size)
        let background = CIImage(color: fillColor).cropped(to: backgroundRect)

        let composited = scaledImage.composited(over: background)
        return composited.cropped(to: backgroundRect)
    }

    private func resizeDirectly(_ image: CIImage, to size: CGSize) -> CIImage {
        let scaleX = size.width / image.extent.width
        let scaleY = size.height / image.extent.height

        let filter = CIFilter.bicubicScaleTransform()
        filter.inputImage = image
        filter.scale = Float(scaleY)
        filter.aspectRatio = Float(scaleX / scaleY)
        let scaledImage = filter.outputImage!

        return scaledImage.cropped(to: CGRect(origin: .zero, size: size))
    }

    private func normalizeAndConvert(_ image: CIImage) -> MLXArray {
        let rawArray = asMLXArrayRaw(image)
        let mean = MLXArray(preprocessor.imageMean)
        let std = MLXArray(preprocessor.imageStd)
        let normalized = (rawArray - mean) / std
        return normalized.asType(.bfloat16)
    }

    private func asMLXArrayRaw(_ image: CIImage) -> MLXArray {
        let size = image.extent.size
        let w = Int(size.width.rounded())
        let h = Int(size.height.rounded())

        let format = CIFormat.RGBA8
        let bytesPerPixel = 4
        let bytesPerRow = w * bytesPerPixel

        var data = Data(count: w * h * bytesPerPixel)
        data.withUnsafeMutableBytes { ptr in
            let colorSpace = CGColorSpace(name: CGColorSpace.sRGB)!
            context.render(
                image,
                toBitmap: ptr.baseAddress!,
                rowBytes: bytesPerRow,
                bounds: image.extent,
                format: format,
                colorSpace: colorSpace
            )
            context.clearCaches()
        }

        let uint8Array = MLXArray(data, [h, w, 4], type: UInt8.self)
        var array = uint8Array.asType(.float32) / 255.0
        array = array[0..., 0..., ..<3]
        array = array.reshaped(1, h, w, 3)

        return array
    }

    public func processBatch(imagesAt paths: [String]) throws -> BatchProcessedImages {
        let items = try paths.map { try process(imageAt: $0) }
        return BatchProcessedImages(items: items)
    }

    public func processBatch(_ images: [CIImage]) throws -> BatchProcessedImages {
        let items = try images.map { try process($0) }
        return BatchProcessedImages(items: items)
    }
}

public enum PaddleOCRVLError: LocalizedError {
    case imageLoadFailed(String)
    case modelLoadFailed(String)
    case tokenizerLoadFailed(String)
    case imageRequired
    case configurationError(String)
    case generationError(String)

    public var errorDescription: String? {
        switch self {
        case .imageLoadFailed(let path):
            return "Failed to load image at: \(path)"
        case .modelLoadFailed(let message):
            return "Failed to load model: \(message)"
        case .tokenizerLoadFailed(let message):
            return "Failed to load tokenizer: \(message)"
        case .imageRequired:
            return "Image is required for OCR"
        case .configurationError(let message):
            return "Configuration error: \(message)"
        case .generationError(let message):
            return "Generation error: \(message)"
        }
    }
}
