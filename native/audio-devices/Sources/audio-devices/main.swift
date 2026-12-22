import Foundation

// Kap only queries input devices. Keep the same JSON contract as the npm wrapper.
let arguments = Array(CommandLine.arguments.dropFirst())
let encoder = JSONEncoder()
switch arguments {
case ["list", "--input", "--json"]:
  FileHandle.standardOutput.write(try encoder.encode(AudioDevice.all.filter { $0.isInput }))
case ["input", "get", "--json"]:
  guard let device = try? AudioDevice.getDefaultDevice(for: .input) else { exit(1) }
  FileHandle.standardOutput.write(try encoder.encode(device))
default:
  exit(1)
}
