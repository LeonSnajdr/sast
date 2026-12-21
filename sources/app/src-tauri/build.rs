fn main() {
	conpty::install();

	tauri_build::build()
}

/*	NOTE: The ConPTY built into Windows gets out of sync with xterm.js when the column count changes.
	A newer ConPTY from the Windows Terminal project is shipped next to the app executable instead,
	portable-pty prefers it over the built-in one. See conpty/README.md.
*/
mod conpty {
	use sha2::{Digest, Sha256};
	use std::path::{Path, PathBuf};
	use std::process::Command;

	const VERSION: &str = "1.25.261109001";
	const URL: &str = "https://github.com/microsoft/terminal/releases/download/v1.25.3131.0/Microsoft.Windows.Console.ConPTY.1.25.261109001.nupkg";

	struct Package {
		dll_entry: &'static str,
		dll_sha256: &'static str,
		exe_entry: &'static str,
		exe_sha256: &'static str,
	}

	const X64: Package = Package {
		dll_entry: "runtimes/win-x64/native/conpty.dll",
		dll_sha256: "e971856f89748dc3b458125e9afdd79b5e9574a7c937676116d3cbbd3b71f492",
		exe_entry: "build/native/runtimes/x64/OpenConsole.exe",
		exe_sha256: "b17e48b07ef153b420f0a6e178bacd31fb4c3390e21ae746586213fc0719a775",
	};

	const ARM64: Package = Package {
		dll_entry: "runtimes/win-arm64/native/conpty.dll",
		dll_sha256: "3608cef830a1c4fbbf3981594ad3f64ebe2df6db98fe43a48a4ca7d2875d8959",
		exe_entry: "build/native/runtimes/arm64/OpenConsole.exe",
		exe_sha256: "c04334f450b5731930b63a28ac4da8a058367242dbcf2fb9b323ea25e5a23252",
	};

	/// Places conpty.dll and OpenConsole.exe in conpty/, where tauri.windows.conf.json bundles them from
	pub fn install() {
		if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
			return;
		}

		let package = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
			Ok("x86_64") => X64,
			Ok("aarch64") => ARM64,
			other => panic!("No ConPTY is shipped for the target architecture {:?}", other),
		};

		let target_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("conpty");
		let dll_path = target_dir.join("conpty.dll");
		let exe_path = target_dir.join("OpenConsole.exe");

		println!("cargo:rerun-if-changed={}", dll_path.display());
		println!("cargo:rerun-if-changed={}", exe_path.display());

		if has_sha256(&dll_path, package.dll_sha256) && has_sha256(&exe_path, package.exe_sha256) {
			return;
		}

		let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
		let nupkg_path = out_dir.join(format!("conpty-{}.nupkg", VERSION));
		let extract_dir = out_dir.join(format!("conpty-{}", VERSION));

		let system32 = PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into())).join("System32");

		run(Command::new(system32.join("curl.exe"))
			.args(["--fail", "--silent", "--show-error", "--location", "--output"])
			.arg(&nupkg_path)
			.arg(URL));

		std::fs::create_dir_all(&extract_dir).unwrap();

		// A nupkg is a zip file, the tar of Windows extracts zip files
		run(Command::new(system32.join("tar.exe"))
			.arg("-xf")
			.arg(&nupkg_path)
			.arg("-C")
			.arg(&extract_dir)
			.args([package.dll_entry, package.exe_entry]));

		std::fs::create_dir_all(&target_dir).unwrap();

		for (entry, sha256, path) in [
			(package.dll_entry, package.dll_sha256, &dll_path),
			(package.exe_entry, package.exe_sha256, &exe_path),
		] {
			let extracted = extract_dir.join(entry);

			if !has_sha256(&extracted, sha256) {
				panic!("{} from the ConPTY package {} does not have the expected checksum", entry, VERSION);
			}

			std::fs::copy(&extracted, path).unwrap();
		}
	}

	fn has_sha256(path: &Path, expected: &str) -> bool {
		let Ok(bytes) = std::fs::read(path) else { return false };

		let actual: String = Sha256::digest(&bytes).iter().map(|byte| format!("{:02x}", byte)).collect();

		actual == expected
	}

	fn run(command: &mut Command) {
		let status = command.status().unwrap_or_else(|error| panic!("Failed to run {:?}: {}", command, error));

		if !status.success() {
			panic!("{:?} failed with {}", command, status);
		}
	}
}
