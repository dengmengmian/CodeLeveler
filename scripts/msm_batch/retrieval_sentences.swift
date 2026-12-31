// Offline diagnostic only. Reads synthetic text and per-query allowed positions from stdin.
import Foundation
import NaturalLanguage
import Darwin

struct Query: Decodable {
    let text: String
    let language: String
    let allowed: [Int]
}

struct Inputs: Decodable {
    let facts: [String]
    let queries: [Query]
}

struct Hit: Encodable {
    let index: Int
    let cosine: Double
}

struct Row: Encodable {
    let language: String
    let queryHasVector: Bool
    let allowed: Int
    let hits: [Hit]
    let elapsedMicros: Double
}

struct Measurement: Encodable {
    let englishDimension, englishRevision, englishIndexed: Int
    let chineseDimension, chineseRevision, chineseIndexed: Int
    let vectorBytes: Int
    let indexingMicros: Double
    let processPeakRSSBytes: Int
    let queries: [Row]
}

func normalized(_ text: String, _ model: NLEmbedding) -> [Double]? {
    guard let vector = model.vector(for: text), vector.count == model.dimension else { return nil }
    let norm = sqrt(vector.reduce(0.0) { $0 + $1 * $1 })
    return norm.isFinite && norm > 0 ? vector.map { $0 / norm } : nil
}

let input = try JSONDecoder().decode(Inputs.self, from: FileHandle.standardInput.readDataToEndOfFile())
let start = DispatchTime.now().uptimeNanoseconds
guard let en = NLEmbedding.sentenceEmbedding(for: .english),
      let zh = NLEmbedding.sentenceEmbedding(for: .simplifiedChinese) else {
    FileHandle.standardError.write(Data("Missing local sentence embeddings.\n".utf8))
    exit(2)
}

// Vectors from two monolingual encoders never share a coordinate space.
let enIndex = input.facts.map { normalized($0, en) }
let zhIndex = input.facts.map { normalized($0, zh) }
let indexingMicros = Double(DispatchTime.now().uptimeNanoseconds - start) / 1000
let enCount = enIndex.compactMap { $0 }.count
let zhCount = zhIndex.compactMap { $0 }.count
let queries = input.queries.map { query -> Row in
    let started = DispatchTime.now().uptimeNanoseconds
    let index = query.language == "en" ? enIndex : zhIndex
    let vector = normalized(query.text, query.language == "en" ? en : zh)
    var hits = [Hit]()
    if let q = vector {
        for i in query.allowed where index.indices.contains(i) {
            guard let fact = index[i] else { continue }
            let score = zip(q, fact).reduce(0.0) { $0 + $1.0 * $1.1 }
            if score > 0 { hits.append(Hit(index: i, cosine: score)) }
        }
        hits.sort { $0.cosine == $1.cosine ? $0.index < $1.index : $0.cosine > $1.cosine }
    }
    return Row(language: query.language, queryHasVector: vector != nil, allowed: query.allowed.count,
               hits: Array(hits.prefix(16)),
               elapsedMicros: Double(DispatchTime.now().uptimeNanoseconds - started) / 1000)
}
var usage = rusage()
guard getrusage(RUSAGE_SELF, &usage) == 0 else { exit(3) }
let output = Measurement(
    englishDimension: en.dimension, englishRevision: en.revision, englishIndexed: enCount,
    chineseDimension: zh.dimension, chineseRevision: zh.revision, chineseIndexed: zhCount,
    vectorBytes: 8 * (enCount * en.dimension + zhCount * zh.dimension),
    indexingMicros: indexingMicros, processPeakRSSBytes: usage.ru_maxrss, queries: queries)
let enc = JSONEncoder()
enc.outputFormatting = [.sortedKeys]
FileHandle.standardOutput.write(try enc.encode(output))
