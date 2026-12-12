import CryptoKit
import Foundation
import Security

struct ChatGPTError: LocalizedError {
    let message: String
    let needsReauthorization: Bool
    var errorDescription: String? { message }

    init(_ message: String, needsReauthorization: Bool = false) {
        self.message = message
        self.needsReauthorization = needsReauthorization
    }

    static let invalidIdentity = Self("Meno could not verify the ChatGPT account.")
    static let reconnect = Self("Reconnect your ChatGPT account in Settings.", needsReauthorization: true)
}

struct ChatGPTCredentials: Codable {
    let accessToken: String
    let refreshToken: String
    let idToken: String
    let expiresAt: Date
    let scopes: String
}

struct ChatGPTAccount: Codable, Identifiable {
    let id: String
    let subject: String
    let email: String?
    var credentials: ChatGPTCredentials?
    var planConsentRequired: Bool?

    // Different workspace registrations can have the same email address.
    var label: String { "\(email ?? "ChatGPT account") · \(id.suffix(6))" }
}

enum ChatGPTAuth {
    static let issuer = "https://auth.openai.com"
    private static let resource = "https://api.openai.com/v1"
    private static let initialClient = "dynamic_agent_client"
    private static let planScope = "chatgpt.tokens.use.direct"
    private static let session: URLSession = {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForRequest = 15
        configuration.timeoutIntervalForResource = 25
        return URLSession(configuration: configuration, delegate: RejectRedirects(), delegateQueue: nil)
    }()

    @MainActor
    static func authorize(hostID: String, previous: ChatGPTAccount?, open: (URL) async -> Bool) async throws -> ChatGPTAccount {
        let state = try randomValue()
        let nonce = try randomValue()
        let verifier = try randomValue()
        let callback = try ChatGPTCallback(state: state)
        defer { callback.close() }
        var redirect: String?
        for try await event in callback.events {
            try Task.checkCancellation()
            switch event {
            case .ready(let port):
                let uri = "http://127.0.0.1:\(port)/auth/callback"
                redirect = uri
                var fields = [
                    "client_id": previous?.id ?? initialClient,
                    "ext_agent_host_id": hostID,
                    "response_type": "code",
                    "redirect_uri": uri,
                    "scope": "openid profile email offline_access resource.invoke \(planScope)",
                    "resource": resource,
                    "state": state,
                    "nonce": nonce,
                    "code_challenge_method": "S256",
                    "code_challenge": Data(SHA256.hash(data: Data(verifier.utf8))).base64URL
                ].merging(previous == nil ? ["agent_name_hint": "Meno"] : [:]) { _, new in new }
                if let email = previous?.email { fields["login_hint"] = email }
                if let idToken = previous?.credentials?.idToken { fields["id_token_hint"] = idToken }
                if previous?.planConsentRequired == true { fields["prompt"] = "consent" }
                var url = URLComponents(string: issuer + "/api/accounts/authorize")!
                url.percentEncodedQuery = form(fields)
                guard let url = url.url, await open(url) else {
                    throw ChatGPTError("Meno could not open your browser.")
                }
            case .response(let code, let returnedID):
                guard let redirect, let clientID = previous?.id ?? returnedID, !clientID.isEmpty, clientID != initialClient,
                      returnedID == nil || returnedID == clientID else {
                    throw ChatGPTError("OpenAI did not return the expected Meno registration.")
                }
                let response = try await token([
                    "grant_type": "authorization_code", "client_id": clientID,
                    "code": code, "code_verifier": verifier, "redirect_uri": redirect,
                    "resource": resource
                ])
                guard let idToken = response.idToken else { throw ChatGPTError.invalidIdentity }
                let claims = try await verify(idToken, clientID: clientID, nonce: nonce, accessToken: response.accessToken)
                guard previous == nil || previous?.subject == claims.sub else { throw ChatGPTError.invalidIdentity }
                let credentials = response.grantsPlan ? try response.credentials(idToken: idToken) : nil
                return ChatGPTAccount(id: clientID, subject: claims.sub,
                                      email: claims.emailVerified == true ? claims.email : nil, credentials: credentials,
                                      planConsentRequired: !response.grantsPlan)
            }
        }
        throw CancellationError()
    }

    static func refresh(_ account: ChatGPTAccount) async throws -> ChatGPTCredentials {
        guard let credentials = account.credentials else { throw ChatGPTError.reconnect }
        let response = try await token([
            "grant_type": "refresh_token", "client_id": account.id,
            "refresh_token": credentials.refreshToken, "resource": resource
        ])
        // The original verified ID token remains the record of the authorization identity.
        return try response.credentials(idToken: credentials.idToken, previousScopes: credentials.scopes)
    }

    static func availableModelIDs(accessToken: String) async throws -> [String] {
        struct Catalog: Decodable {
            struct Model: Decodable {
                let slug: String
                let visibility: String
            }
            let models: [Model]
        }
        var request = URLRequest(url: URL(string: resource + "/models")!)
        request.setValue("Bearer \(accessToken)", forHTTPHeaderField: "Authorization")
        let (data, response) = try await session.data(for: request)
        guard (response as? HTTPURLResponse)?.statusCode == 200 else {
            throw ChatGPTError("Meno could not load ChatGPT’s model list.")
        }
        return try JSONDecoder().decode(Catalog.self, from: data).models
            .filter { $0.visibility == "list" }.map(\.slug)
    }

    static func revoke(_ account: ChatGPTAccount) async -> Bool {
        guard let token = account.credentials?.refreshToken else { return true }
        let fields = ["token": token, "token_type_hint": "refresh_token", "client_id": account.id]
        for attempt in 0..<2 {
            do {
                let (_, response) = try await session.data(for: post("/api/accounts/oauth/revoke", fields))
                if let status = (response as? HTTPURLResponse)?.statusCode {
                    if status == 200 { return true }
                    if status < 500 { return false }
                }
            } catch {
                if Task.isCancelled { return false }
            }
            if attempt == 0 { try? await Task.sleep(for: .seconds(1)) }
        }
        return false
    }

    private static func post(_ path: String, _ fields: [String: String]) -> URLRequest {
        var request = URLRequest(url: URL(string: issuer + path)!)
        request.httpMethod = "POST"
        request.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
        request.httpBody = Data(form(fields).utf8)
        return request
    }

    private static func form(_ fields: [String: String]) -> String {
        let allowed = CharacterSet(charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~")
        return fields.sorted { $0.key < $1.key }.map { key, value in
            "\(key)=\(value.addingPercentEncoding(withAllowedCharacters: allowed)!)"
        }.joined(separator: "&")
    }

    private static func randomValue() throws -> String {
        var bytes = [UInt8](repeating: 0, count: 32)
        guard SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes) == errSecSuccess else {
            throw ChatGPTError("Meno could not start a secure sign-in. Try again.")
        }
        return Data(bytes).base64URL
    }

    private static func token(_ fields: [String: String]) async throws -> TokenResponse {
        let (data, response) = try await session.data(for: post("/api/accounts/oauth/token", fields))
        guard let status = (response as? HTTPURLResponse)?.statusCode, status == 200 else {
            struct OAuthFailure: Decodable { let error: String }
            let failure = try? JSONDecoder().decode(OAuthFailure.self, from: data)
            let terminalRefreshErrors = ["invalid_grant", "invalid_refresh_token", "token_expired",
                                         "refresh_token_expired", "refresh_token_invalidated", "refresh_token_reused"]
            if let error = failure?.error, terminalRefreshErrors.contains(error) { throw ChatGPTError.reconnect }
            throw ChatGPTError("OpenAI could not complete the sign-in request. Try again.")
        }
        guard let token = try? JSONDecoder.convertSnakeCase.decode(TokenResponse.self, from: data) else {
            throw ChatGPTError("OpenAI returned an incomplete sign-in response.")
        }
        return token
    }

    private struct TokenResponse: Decodable {
        let accessToken: String
        let refreshToken: String?
        let idToken: String?
        let tokenType: String
        let expiresIn: Int
        let scope: String?

        var grantsPlan: Bool { scope?.split(separator: " ").contains(Substring(planScope)) == true }

        func credentials(idToken: String, previousScopes: String? = nil) throws -> ChatGPTCredentials {
            let scopes = scope ?? previousScopes ?? ""
            guard scopes.split(separator: " ").contains(Substring(planScope)) else {
                throw ChatGPTError("ChatGPT plan usage was not granted. Use an eligible account and allow plan usage, or connect an API key.")
            }
            guard tokenType.lowercased() == "bearer", !accessToken.isEmpty,
                  let refreshToken, !refreshToken.isEmpty, expiresIn > 0 else {
                throw ChatGPTError("OpenAI did not issue a renewable sign-in session.")
            }
            return ChatGPTCredentials(accessToken: accessToken, refreshToken: refreshToken, idToken: idToken,
                                      expiresAt: Date().addingTimeInterval(TimeInterval(expiresIn)), scopes: scopes)
        }
    }

    struct Claims: Decodable {
        let iss: String
        let sub: String
        let aud: Audience
        let exp: Double
        let iat: Double
        let nonce: String
        let azp: String?
        let nbf: Double?
        let atHash: String?
        let email: String?
        let emailVerified: Bool?
    }

    struct Audience: Decodable {
        let values: [String]

        init(from decoder: Decoder) throws {
            let container = try decoder.singleValueContainer()
            if let string = try? container.decode(String.self) { values = [string] }
            else { values = try container.decode([String].self) }
        }
    }

    struct SigningKey: Decodable {
        let kid: String
        let kty: String
        let use: String?
        let alg: String?
        let keyOps: [String]?
        let n: String
        let e: String
    }

    private struct KeySet: Decodable { let keys: [SigningKey] }

    private static func verify(_ token: String, clientID: String, nonce: String, accessToken: String) async throws -> Claims {
        let (data, response) = try await session.data(from: URL(string: issuer + "/.well-known/jwks.json")!)
        guard (response as? HTTPURLResponse)?.statusCode == 200,
              let keySet = try? JSONDecoder.convertSnakeCase.decode(KeySet.self, from: data) else {
            throw ChatGPTError.invalidIdentity
        }
        return try verifiedClaims(token, keys: keySet.keys, clientID: clientID, nonce: nonce, accessToken: accessToken, now: Date())
    }

    static func verifiedClaims(_ token: String, keys: [SigningKey], clientID: String, nonce: String, accessToken: String, now: Date) throws -> Claims {
        struct Header: Decodable { let alg: String; let kid: String }
        let parts = token.split(separator: ".", omittingEmptySubsequences: false)
        guard token.utf8.count <= 65_536, parts.count == 3,
              let headerData = Data(base64URL: String(parts[0])),
              let header = try? JSONDecoder().decode(Header.self, from: headerData), header.alg == "RS256", !header.kid.isEmpty,
              let claimsData = Data(base64URL: String(parts[1])),
              let signature = Data(base64URL: String(parts[2])) else { throw ChatGPTError.invalidIdentity }
        let matching = keys.filter { $0.kid == header.kid }
        guard matching.count == 1, let jwk = matching.first, jwk.kty == "RSA",
              jwk.use == nil || jwk.use == "sig", jwk.alg == nil || jwk.alg == "RS256",
              jwk.keyOps?.contains("verify") ?? true,
              let modulus = Data(base64URL: jwk.n), let exponent = Data(base64URL: jwk.e) else {
            throw ChatGPTError.invalidIdentity
        }
        let pkcs1 = der(0x30, derInteger(modulus) + derInteger(exponent))
        let attributes: [CFString: Any] = [kSecAttrKeyType: kSecAttrKeyTypeRSA, kSecAttrKeyClass: kSecAttrKeyClassPublic]
        guard let key = SecKeyCreateWithData(pkcs1 as CFData, attributes as CFDictionary, nil),
              SecKeyGetBlockSize(key) >= 256,
              SecKeyVerifySignature(key, .rsaSignatureMessagePKCS1v15SHA256,
                                    Data("\(parts[0]).\(parts[1])".utf8) as CFData, signature as CFData, nil),
              let claims = try? JSONDecoder.convertSnakeCase.decode(Claims.self, from: claimsData) else {
            throw ChatGPTError.invalidIdentity
        }
        let now = now.timeIntervalSince1970
        guard claims.iss == issuer, !claims.sub.isEmpty, claims.aud.values.contains(clientID),
              (claims.azp ?? (claims.aud.values.count == 1 ? clientID : "")) == clientID,
              claims.exp > now - 5, claims.iat <= now + 5, claims.exp > claims.iat,
              (claims.nbf ?? now) <= now + 5, claims.nonce == nonce else { throw ChatGPTError.invalidIdentity }
        if let hash = claims.atHash, hash != Data(SHA256.hash(data: Data(accessToken.utf8)).prefix(16)).base64URL {
            throw ChatGPTError.invalidIdentity
        }
        return claims
    }

    private static func derInteger(_ bytes: Data) -> Data {
        var unsigned = Data(bytes.drop(while: { $0 == 0 }))
        if unsigned.first.map({ $0 >= 128 }) ?? true { unsigned.insert(0, at: 0) }
        return der(0x02, unsigned)
    }

    private static func der(_ tag: UInt8, _ contents: Data) -> Data {
        var count = contents.count
        if count < 128 { return Data([tag, UInt8(count)]) + contents }
        var length: [UInt8] = []
        while count > 0 {
            length.insert(UInt8(count & 0xff), at: 0)
            count >>= 8
        }
        return Data([tag, 0x80 | UInt8(length.count)] + length) + contents
    }

    private final class RejectRedirects: NSObject, URLSessionTaskDelegate {
        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                        newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
            completionHandler(nil)
        }
    }
}

private extension Data {
    init?(base64URL: String) {
        let value = base64URL.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        self.init(base64Encoded: value + String(repeating: "=", count: (4 - value.count % 4) % 4))
    }

    var base64URL: String {
        base64EncodedString().replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
    }
}

private extension JSONDecoder {
    static var convertSnakeCase: JSONDecoder {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return decoder
    }
}
