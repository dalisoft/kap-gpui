import AppKit

let args = CommandLine.arguments
guard args.count == 6, args[2] == "--size", args[5] == "buffer",
      let pid = Int32(args[1]), let size = Double(args[3]), size > 0,
      let icon = NSRunningApplication(processIdentifier: pid)?.icon else { exit(1) }
let image = NSImage(size: NSSize(width: size, height: size))
image.lockFocus()
icon.draw(in: NSRect(origin: .zero, size: image.size))
image.unlockFocus()
guard let tiff = image.tiffRepresentation,
      let png = NSBitmapImageRep(data: tiff)?.representation(using: .png, properties: [:]) else { exit(1) }
FileHandle.standardOutput.write(png)
