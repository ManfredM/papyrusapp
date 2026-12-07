import Foundation

/// REQ-PAP-064 / DET-PAP-038 (issue #2009): scrub all ambient `PAPYRUS_*`
/// overrides from child environments unless explicit development/automation mode
/// is active, then assign only the host-owned variables.
enum PapyrusServerEnvironment {
    static func sanitized(
        baseEnvironment: [String: String],
        supportDirectoryName: String,
        startupID: String,
        chooserEndpointPath: String?,
        deviceName: String,
        developmentEnvironmentSecretsEnabled: Bool,
        candidateAutomationEnabled: Bool
    ) -> [String: String] {
        var environment = baseEnvironment
        if !developmentEnvironmentSecretsEnabled && !candidateAutomationEnabled {
            for key in environment.keys where key.uppercased().hasPrefix("PAPYRUS_") {
                environment.removeValue(forKey: key)
            }
        }
        environment["PAPYRUS_SUPPORT_DIRECTORY"] = supportDirectoryName
        environment["PAPYRUS_STARTUP_ID"] = startupID
        environment["PAPYRUS_CHOOSER_ENDPOINT"] = chooserEndpointPath
        environment["PAPYRUS_DEVICE_NAME"] = deviceName
        if developmentEnvironmentSecretsEnabled {
            environment["PAPYRUS_DEVELOPMENT_ENV_SECRETS"] = "1"
        }
        return environment
    }
}
