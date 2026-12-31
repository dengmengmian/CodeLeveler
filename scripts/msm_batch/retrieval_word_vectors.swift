// Offline experiment only. Never request downloads or access a user's Vault.
import Foundation
import NaturalLanguage
import Darwin

struct Query: Decodable {
    let words: [String]
    let allowed: [Int]
}

struct Inputs: Decodable {
    let facts: [[String]]
    let queries: [Query]
}

struct Hit: Encodable {
    let index: Int
    let cosine: Double
}

struct Result: Encodable {
    let hits: [Hit]
    let elapsedMicros: Double
}

let input = try JSONDecoder().decode(Inputs.self, from: FileHandle.standardInput.readDataToEndOfFile())
let start = DispatchTime.now().uptimeNanoseconds
guard let model = NLEmbedding.wordEmbedding(for: .english) else {
    FileHandle.standardError.write(Data("No local English word embedding.\n".utf8))
    exit(2)
}
let weights = Dictionary(input.facts.flatMap { Array(Set($0)) }.map { ($0, 1) },
                         uniquingKeysWith: +)
let vectors = Dictionary(uniqueKeysWithValues: Set(input.facts.flatMap { $0 }
    + input.queries.flatMap { $0.words }).compactMap { token in
        model.vector(for: token).map { (token, $0) }
    })

func centroid(_ words: [String]) -> [Double]? {
    var result = Array(repeating: 0.0, count: model.dimension)
    for token in words {
        guard let values = vectors[token] else { continue }
        let inverseDF = log(Double(input.facts.count + 1) / Double((weights[token] ?? 0) + 1))
        for index in result.indices { result[index] += inverseDF * values[index] }
    }
    let norm = sqrt(result.reduce(0.0) { $0 + $1 * $1 })
    return norm > 0 ? result.map { $0 / norm } : nil
}

let index = input.facts.map(centroid)
let indexingMicros = Double(DispatchTime.now().uptimeNanoseconds - start) / 1000
let queries = input.queries.map { query -> Result in
    let start = DispatchTime.now().uptimeNanoseconds
    var hits = [Hit]()
    if let queryVector = centroid(query.words) {
        for i in query.allowed {
            guard let fact = index[i] else { continue }
            let cosine = zip(queryVector, fact).reduce(0.0) { $0 + $1.0 * $1.1 }
            if cosine > 0 {
                hits.append(Hit(index: i, cosine: cosine))
            }
        }
        hits.sort { $0.cosine == $1.cosine ? $0.index < $1.index : $0.cosine > $1.cosine }
    }
    return Result(hits: Array(hits.prefix(16)),
                  elapsedMicros: Double(DispatchTime.now().uptimeNanoseconds - start) / 1000)
}
struct Measurement: Encodable {
    let revision: Int
    let vocabularySize: Int
    let dimension: Int
    let indexingMicros: Double
    let vectorBytes: Int
    let processPeakRSSBytes: Int
    let englishSentenceAvailable: Bool
    let chineseSentenceAvailable: Bool
    let chineseWordAvailable: Bool
    let queries: [Result]
}
var usage = rusage()
guard getrusage(RUSAGE_SELF, &usage) == 0 else { exit(3) }
let output = Measurement(revision: model.revision, vocabularySize: model.vocabularySize,
                         dimension: model.dimension, indexingMicros: indexingMicros,
                         vectorBytes: index.compactMap { $0 }.count * model.dimension * 8,
                         processPeakRSSBytes: usage.ru_maxrss,
                         englishSentenceAvailable: NLEmbedding.sentenceEmbedding(for: .english) != nil,
                         chineseSentenceAvailable: NLEmbedding.sentenceEmbedding(for: .simplifiedChinese) != nil,
                         chineseWordAvailable: NLEmbedding.wordEmbedding(for: .simplifiedChinese) != nil,
                         queries: queries)
FileHandle.standardOutput.write(try JSONEncoder().encode(output))
