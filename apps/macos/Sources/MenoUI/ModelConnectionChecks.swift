#if os(macOS)
import Foundation
import Security

/// Local integration checks. These use a loopback request and an in-memory signing key.
enum ModelConnectionChecks {
    @MainActor
    static func run() async throws {
        let examples: [(String, ProviderChoice?)] = [
            ("\n sk-ant-api03-example\t", .anthropicHosted),
            ("sk-proj-example", .openAIHosted),
            ("sk-svcacct-example", .openAIHosted),
            ("sk-or-other-service", nil),
            ("sk-ant-oat01-not-an-api-key", nil),
            ("sk-unrecognized", nil)
        ]
        for (key, expected) in examples where ProviderChoice.detect(key: key) != expected {
            throw ChatGPTError("API key detection did not match the expected provider.")
        }
        let settings = SettingsStore(demo: true)
        let plan = settings.modelConfig(for: .chatGPT, credential: "example", accountID: "test")
        let api = settings.modelConfig(for: .openAIHosted, credential: "example")
        guard plan.model == "gpt-6.2-sol", plan.serviceTier == "ultrafast", api.serviceTier == "default" else {
            throw ChatGPTError("Hosted model settings did not use the expected speed defaults.")
        }
        try await checkCallback()
        try checkIdentity()
    }

    @MainActor
    private static func checkCallback() async throws {
        let listener = try ChatGPTCallback(state: "expected", timeoutSeconds: 5)
        defer { listener.close() }
        var events = listener.events.makeAsyncIterator()
        guard case .ready(let port) = try await events.next() else { throw ChatGPTError("OAuth listener did not start.") }
        let origin = "http://127.0.0.1:\(port)/auth/callback"
        for query in ["state=wrong", "state=expected&state=expected"] {
            let (_, response) = try await URLSession.shared.data(from: URL(string: origin + "?code=test&" + query)!)
            guard (response as? HTTPURLResponse)?.statusCode == 400 else {
                throw ChatGPTError("OAuth listener accepted a mismatched or repeated state.")
            }
        }
        let url = URL(string: origin + "?code=test%2Bcode&state=expected&client_id=oaiapp_test")!
        let (_, response) = try await URLSession.shared.data(from: url)
        guard (response as? HTTPURLResponse)?.statusCode == 200,
              case .response(let code, let clientID) = try await events.next(),
              code == "test+code", clientID == "oaiapp_test" else {
            throw ChatGPTError("OAuth listener did not accept a valid callback.")
        }
    }

    private static func checkIdentity() throws {
        guard let key = SecKeyCreateRandomKey([kSecAttrKeyType: kSecAttrKeyTypeRSA, kSecAttrKeySizeInBits: 2048] as CFDictionary, nil),
              let publicKey = SecKeyCopyPublicKey(key),
              let der = SecKeyCopyExternalRepresentation(publicKey, nil) as Data? else {
            throw ChatGPTError("Could not generate the local OAuth test key.")
        }
        // A generated RSA public key contains two DER integers in a sequence.
        var index = 0
        func field(_ tag: UInt8) throws -> Data {
            guard der[index] == tag else { throw ChatGPTError("Unexpected RSA test key format.") }
            index += 1
            let first = Int(der[index])
            index += 1
            var count = first
            if first >= 128 {
                count = 0
                for _ in 0..<(first & 127) {
                    count = (count << 8) + Int(der[index])
                    index += 1
                }
            }
            return der[index..<(index + count)]
        }
        _ = try field(0x30)
        let modulus = try field(0x02)
        index += modulus.count
        let exponent = try field(0x02)
        let jwk = ChatGPTAuth.SigningKey(kid: "test", kty: "RSA", use: "sig", alg: "RS256", keyOps: ["verify"],
                                        n: base64URL(Data(modulus.drop(while: { $0 == 0 }))), e: base64URL(exponent))
        let header = base64URL(Data(#"{"alg":"RS256","kid":"test"}"#.utf8))
        let claims = base64URL(Data(#"{"iss":"https://auth.openai.com","sub":"test-user","aud":["oaiapp_test"],"exp":2000,"iat":1000,"nonce":"test-nonce"}"#.utf8))
        let input = "\(header).\(claims)"
        guard let signature = SecKeyCreateSignature(key, .rsaSignatureMessagePKCS1v15SHA256, Data(input.utf8) as CFData, nil) as Data? else {
            throw ChatGPTError("Could not sign the OAuth test token.")
        }
        let token = "\(input).\(base64URL(signature))"
        func verify(_ token: String, client: String = "oaiapp_test", nonce: String = "test-nonce", time: Double = 1500) throws -> String {
            try ChatGPTAuth.verifiedClaims(token, keys: [jwk], clientID: client, nonce: nonce, accessToken: "example",
                                           now: Date(timeIntervalSince1970: time)).sub
        }
        guard try verify(token) == "test-user",
              (try? verify(token, client: "oaiapp_other")) == nil,
              (try? verify(token, nonce: "wrong")) == nil,
              (try? verify(token, time: 2010)) == nil,
              (try? verify("\(input).AAAA")) == nil else {
            throw ChatGPTError("OAuth identity validation failed a signature or claim check.")
        }
    }

    private static func base64URL(_ data: Data) -> String {
        data.base64EncodedString().replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
    }
}
#endif
