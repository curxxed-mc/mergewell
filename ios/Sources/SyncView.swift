import AVFoundation
import CoreImage.CIFilterBuiltins
import SwiftUI
import VisionKit

/// Keeping the accounts the same on the user's other devices.
struct SyncView: View {
    @Environment(AppModel.self) private var app
    @State private var code = ""
    @State private var scanning = false
    @State private var showing: ShownCode?
    @State private var asking: Question?
    @State private var busy = false
    @State private var problem: String?

    enum Question { case stop, changeCode, replace }

    var body: some View {
        List {
            if let problem = problem ?? app.syncProblem {
                Label(problem, systemImage: "exclamationmark.triangle").foregroundStyle(.red)
            }
            if let owner = app.syncOwner { on(owner) } else { off }
        }
        .disabled(busy)
        .overlay { if busy { ProgressView() } }
        .navigationTitle("Sync logins")
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await app.sync() }
        .sheet(isPresented: $scanning) {
            ScannerView { found in
                scanning = false
                join(found)
            }
        }
        .sheet(item: $showing) { ShownCodeView(code: $0.text, owner: app.syncOwner ?? "") }
        .alert(
            title, isPresented: .init(get: { asking != nil }, set: { if !$0 { asking = nil } }),
            presenting: asking
        ) { question in
            switch question {
            case .stop: Button("Turn off", role: .destructive) { go { try $0.stopSync() } }
            case .changeCode: Button("Change the code", role: .destructive) { go { try $0.changeSyncCode() } }
            case .replace: Button("Replace", role: .destructive) { go { try $0.startSync(replace: true) } }
            }
        } message: { question in
            switch question {
            case .stop: Text("Your accounts stay here and on your other devices.")
            case .changeCode:
                Text("Your other devices stop syncing until they get the new code. Do this if you lost one. It still has the logins it got before: revoke those tokens on their websites.")
            case .replace:
                Text("There are synced logins on your GitHub account already. To join the devices using them, scan their code instead. If you replace them, those devices stop syncing.")
            }
        }
    }

    private var title: String {
        switch asking {
        case .stop: "Turn off syncing here?"
        case .changeCode: "Change the code?"
        case .replace: "Replace the synced logins?"
        case nil: ""
        }
    }

    @ViewBuilder private var off: some View {
        let github = app.accounts.contains { $0.host == "github.com" }
        Section {
            if github {
                if DataScannerViewController.isSupported {
                    Button("Scan a code", systemImage: "qrcode.viewfinder") { scanning = true }
                }
                SecureField("Or paste a code", text: $code)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .accessibilityIdentifier("code")
                Button("Join") { join(code) }.disabled(code.isEmpty)
            } else {
                Text("Sign in to GitHub under Accounts first.")
            }
        } header: {
            Text("From a device that syncs already")
        } footer: {
            Text("On the computer: Settings, Accounts, Sync logins, Add a device.")
        }
        if github {
            Section {
                Button("Set up on this phone") { go { try $0.startSync(replace: false) } }
            } header: {
                Text("Or start here")
            } footer: {
                Text("Your accounts are encrypted on this phone and saved in a private repository, \"mergewell-sync\", on your GitHub account. Only your devices can read them.")
            }
        }
    }

    @ViewBuilder private func on(_ owner: String) -> some View {
        Section {
            LabeledContent("Kept by", value: "@\(owner)")
            LabeledContent("Status", value: app.syncing ? "Syncing" : app.syncProblem == nil ? "Up to date" : "Not up to date")
            Button("Sync now", systemImage: "arrow.triangle.2.circlepath") { Task { await app.sync() } }
                .disabled(app.syncing)
        } footer: {
            Text("Your accounts are encrypted in \(owner)/mergewell-sync on GitHub. Ones you sign in to with your browser are only listed: each device signs in to those itself.")
        }
        Section {
            Button("Add a device", systemImage: "qrcode") {
                let core = app.core
                Task {
                    do { showing = ShownCode(text: try await offMain { try core.syncCode() }) }
                    catch { problem = error.reason }
                }
            }
            Button("Change the code", systemImage: "key") { asking = .changeCode }
            Button("Turn off here", systemImage: "xmark.circle", role: .destructive) { asking = .stop }
        }
    }

    private func join(_ code: String) {
        go { try $0.joinSync(code: code) }
    }

    private func go(_ work: @escaping @Sendable (Mergewell) throws -> Void) {
        let core = app.core
        (busy, problem) = (true, nil)
        Task {
            do {
                try await offMain { try work(core) }
                code = ""
                app.syncChanged()
                await app.sync()
            } catch AppError.AlreadySyncing {
                asking = .replace
            } catch {
                problem = error.reason
            }
            busy = false
        }
    }
}

struct ShownCode: Identifiable {
    let id = UUID()
    let text: String
}

private struct ShownCodeView: View {
    let code: String
    let owner: String
    @Environment(\.dismiss) private var dismiss
    @State private var copied = false

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 20) {
                    if let image {
                        Image(uiImage: image)
                            .interpolation(.none)
                            .resizable()
                            .scaledToFit()
                            .frame(maxWidth: 280)
                            // Scanners want a light edge around it.
                            .padding(16)
                            .background(.white, in: RoundedRectangle(cornerRadius: 12))
                            .accessibilityLabel("Sync code")
                    }
                    Text("On the other device, sign in to GitHub as @\(owner). Then scan this or paste it under Sync logins.")
                    Text("Don't share it. Anyone with this code and access to that repository can read your logins.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                    Button(copied ? "Copied for two minutes" : "Copy as text", systemImage: "doc.on.doc") {
                        UIPasteboard.general.setItems(
                            [["public.utf8-plain-text": code]],
                            options: [.expirationDate: Date.now.addingTimeInterval(120)])
                        copied = true
                    }
                }
                .multilineTextAlignment(.center)
                .padding()
            }
            .navigationTitle("Add a device")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Done") { dismiss() } }
        }
    }

    private var image: UIImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(code.utf8)
        guard let output = filter.outputImage,
              let drawn = CIContext().createCGImage(output, from: output.extent)
        else { return nil }
        return UIImage(cgImage: drawn)
    }
}

/// The camera, looking for a sync code.
private struct ScannerView: View {
    let found: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var problem: String?

    var body: some View {
        NavigationStack {
            Group {
                if let problem {
                    ContentUnavailableView(
                        "Can't use the camera", systemImage: "camera", description: Text(problem))
                } else {
                    Scanner(found: found, problem: $problem).ignoresSafeArea(edges: .bottom)
                }
            }
            .navigationTitle("Scan a code")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Cancel") { dismiss() } }
        }
    }
}

private struct Scanner: UIViewControllerRepresentable {
    let found: (String) -> Void
    @Binding var problem: String?

    func makeCoordinator() -> Coordinator { Coordinator(found: found) }

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])], isHighlightingEnabled: true)
        scanner.delegate = context.coordinator
        Task { @MainActor in
            guard await AVCaptureDevice.requestAccess(for: .video) else {
                problem = "Allow the camera for this app in Settings, or paste the code instead."
                return
            }
            do { try scanner.startScanning() } catch {
                problem = "\(error.localizedDescription) Paste the code instead."
            }
        }
        return scanner
    }

    func updateUIViewController(_: DataScannerViewController, context _: Context) {}

    static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator _: Coordinator) {
        scanner.stopScanning()
    }

    @MainActor
    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let found: (String) -> Void
        private var done = false

        init(found: @escaping (String) -> Void) { self.found = found }

        func dataScanner(
            _: DataScannerViewController, didAdd items: [RecognizedItem], allItems _: [RecognizedItem]
        ) {
            for case .barcode(let code) in items {
                // Other codes may be in view as well.
                guard !done, let text = code.payloadStringValue, text.hasPrefix("mergewell-sync:") else { continue }
                done = true
                found(text)
            }
        }
    }
}
