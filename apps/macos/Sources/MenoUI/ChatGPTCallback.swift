import Foundation
import Network

/// A one-use OAuth callback bound to IPv4 loopback on an available port.
@MainActor
final class ChatGPTCallback {
    enum Event {
        case ready(UInt16)
        case response(code: String, clientID: String?)
    }

    let events: AsyncThrowingStream<Event, Error>
    private let continuation: AsyncThrowingStream<Event, Error>.Continuation
    private let listener: NWListener
    private let state: String
    private var timeout: Task<Void, Never>?
    private var connections: [ObjectIdentifier: NWConnection] = [:]
    private var finished = false

    init(state: String, timeoutSeconds: Int = 300) throws {
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        listener = try NWListener(using: parameters)
        self.state = state
        (events, continuation) = AsyncThrowingStream.makeStream()
        listener.stateUpdateHandler = { [weak self] update in
            Task { @MainActor in self?.changed(update) }
        }
        listener.newConnectionHandler = { [weak self] connection in
            Task { @MainActor in self?.accept(connection) ?? connection.cancel() }
        }
        listener.start(queue: .main)
        timeout = Task { [weak self] in
            try? await Task.sleep(for: .seconds(timeoutSeconds))
            guard !Task.isCancelled else { return }
            self?.close(ChatGPTError("ChatGPT sign-in timed out. Try again."))
        }
    }

    func close(_ error: Error? = nil) {
        finished = true
        timeout?.cancel()
        listener.cancel()
        for connection in connections.values { connection.cancel() }
        connections.removeAll()
        continuation.finish(throwing: error)
    }

    private func changed(_ update: NWListener.State) {
        guard !finished else { return }
        switch update {
        case .ready:
            if let port = listener.port { continuation.yield(.ready(port.rawValue)) }
        case .failed, .waiting:
            close(ChatGPTError("Meno could not open the local sign-in callback. Try again."))
        default:
            break
        }
    }

    private func accept(_ connection: NWConnection) {
        guard !finished, connections.count < 8 else { connection.cancel(); return }
        connections[ObjectIdentifier(connection)] = connection
        connection.start(queue: .main)
        receive(connection, buffer: Data())
    }

    private func receive(_ connection: NWConnection, buffer: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 4096) { [weak self] data, _, done, error in
            Task { @MainActor in
                guard let self, !self.finished else { connection.cancel(); return }
                let request = buffer + (data ?? Data())
                if error != nil || request.count > 16_384 {
                    self.reply(connection, status: "400 Bad Request", message: "Invalid sign-in callback.")
                } else if request.range(of: Data("\r\n\r\n".utf8)) != nil {
                    self.respond(connection, request: request)
                } else if done {
                    self.connections.removeValue(forKey: ObjectIdentifier(connection))
                    connection.cancel()
                } else {
                    self.receive(connection, buffer: request)
                }
            }
        }
    }

    private func respond(_ connection: NWConnection, request: Data) {
        guard let firstLine = String(data: request, encoding: .utf8)?.components(separatedBy: "\r\n").first,
              let result = Self.parse(firstLine, state: state) else {
            reply(connection, status: "400 Bad Request", message: "Invalid sign-in callback.")
            return
        }
        finished = true
        listener.cancel()
        switch result {
        case .success(let event):
            reply(connection, status: "200 OK", message: "Return to Meno to finish connecting your ChatGPT account.")
            continuation.yield(event)
            continuation.finish()
        case .failure(let error):
            reply(connection, status: "200 OK", message: "Return to Meno to review your sign-in.")
            continuation.finish(throwing: error)
        }
    }

    private func reply(_ connection: NWConnection, status: String, message: String) {
        connections.removeValue(forKey: ObjectIdentifier(connection))
        let body = "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>Meno</title><p>\(message)</p></html>"
        let headers = "HTTP/1.1 \(status)\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: \(body.utf8.count)\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'\r\nConnection: close\r\n\r\n"
        connection.send(content: Data((headers + body).utf8), completion: .contentProcessed { _ in connection.cancel() })
    }

    static func parse(_ requestLine: String, state: String) -> Result<Event, ChatGPTError>? {
        let parts = requestLine.split(separator: " ")
        guard parts.count == 3, parts[0] == "GET", parts[1].hasPrefix("/auth/callback?"),
              let query = URLComponents(string: String(parts[1]))?.queryItems else { return nil }
        let parameters = Dictionary(grouping: query, by: \.name)
        guard parameters.values.allSatisfy({ $0.count == 1 }),
              parameters["state"]?.first?.value == state else { return nil }
        if parameters["error"] != nil {
            return .failure(ChatGPTError("ChatGPT sign-in was declined or could not be completed."))
        }
        guard let code = parameters["code"]?.first?.value, !code.isEmpty else { return nil }
        return .success(.response(code: code, clientID: parameters["client_id"]?.first?.value))
    }
}
