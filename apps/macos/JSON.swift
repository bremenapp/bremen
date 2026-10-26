import Foundation

// Opaque provider details, configuration and evidence retain their JSON shape.
// Native control, identifiers and timeline fields use dedicated wire types.
enum JSON: Codable, Equatable, NativeValue {
  case object([String: JSON])
  case array([JSON])
  case string(String)
  case integer(Int64)
  case number(Double)
  case bool(Bool)
  case null

  init(from decoder: Decoder) throws {
    let c = try decoder.singleValueContainer()
    if c.decodeNil() {
      self = .null
    } else if let v = try? c.decode(Bool.self) {
      self = .bool(v)
    } else if let v = try? c.decode(Int64.self) {
      self = .integer(v)
    } else if let v = try? c.decode(Double.self) {
      self = .number(v)
    } else if let v = try? c.decode(String.self) {
      self = .string(v)
    } else if let v = try? c.decode([JSON].self) {
      self = .array(v)
    } else {
      self = .object(try c.decode([String: JSON].self))
    }
  }
  func encode(to encoder: Encoder) throws {
    var c = encoder.singleValueContainer()
    switch self {
    case .object(let v): try c.encode(v)
    case .array(let v): try c.encode(v)
    case .string(let v): try c.encode(v)
    case .integer(let v): try c.encode(v)
    case .number(let v): try c.encode(v)
    case .bool(let v): try c.encode(v)
    case .null: try c.encodeNil()
    }
  }
  subscript(_ key: String) -> JSON {
    if case .object(let v) = self { return v[key] ?? .null }
    return .null
  }
  var text: String {
    if case .string(let v) = self { return v }
    return ""
  }
  var int: Int64 {
    if case .integer(let v) = self { return v }
    return 0
  }
  var flag: Bool {
    if case .bool(let v) = self { return v }
    return false
  }
  var items: [JSON] {
    if case .array(let v) = self { return v }
    return []
  }
  var pretty: String {
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
    return (try? String(data: encoder.encode(self), encoding: .utf8)) ?? ""
  }
}
