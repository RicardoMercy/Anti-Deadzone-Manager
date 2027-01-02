#[cfg(windows)]
mod lzms {
    use std::ffi::c_void;

    pub const COMPRESS_ALGORITHM_LZMS: u32 = 5;

    #[link(name = "cabinet")]
    extern "system" {
        fn CreateCompressor(
            algorithm: u32,
            allocation_routines: *const c_void,
            compressor_handle: *mut isize,
        ) -> i32;
        fn Compress(
            compressor_handle: isize,
            uncompressed_data: *const u8,
            uncompressed_data_size: usize,
            compressed_buffer: *mut u8,
            compressed_buffer_size: usize,
            compressed_data_size: *mut usize,
        ) -> i32;
        fn CloseCompressor(compressor_handle: isize) -> i32;

        fn CreateDecompressor(
            algorithm: u32,
            allocation_routines: *const c_void,
            decompressor_handle: *mut isize,
        ) -> i32;
        fn Decompress(
            decompressor_handle: isize,
            compressed_data: *const u8,
            compressed_data_size: usize,
            uncompressed_buffer: *mut u8,
            uncompressed_buffer_size: usize,
            uncompressed_data_size: *mut usize,
        ) -> i32;
        fn CloseDecompressor(decompressor_handle: isize) -> i32;
    }

    pub fn compress_and_verify(raw: &[u8]) -> Vec<u8> {
        unsafe {
            let mut ch: isize = 0;
            assert!(
                CreateCompressor(COMPRESS_ALGORITHM_LZMS, std::ptr::null(), &mut ch) != 0 && ch != 0,
                "CreateCompressor(LZMS) failed"
            );
            let mut needed: usize = 0;
            let _ = Compress(
                ch,
                raw.as_ptr(),
                raw.len(),
                std::ptr::null_mut(),
                0,
                &mut needed,
            );
            assert!(needed > 0, "Compress size query returned 0");
            let mut comp = vec![0u8; needed];
            let mut out_len: usize = 0;
            let ok_c = Compress(
                ch,
                raw.as_ptr(),
                raw.len(),
                comp.as_mut_ptr(),
                comp.len(),
                &mut out_len,
            );
            CloseCompressor(ch);
            assert!(ok_c != 0, "Compress(LZMS) failed");
            comp.truncate(out_len);

            // Round-trip verify at build time so a corrupted bundle can never compile.
            let mut dh: isize = 0;
            assert!(
                CreateDecompressor(COMPRESS_ALGORITHM_LZMS, std::ptr::null(), &mut dh) != 0
                    && dh != 0,
                "CreateDecompressor(LZMS) failed"
            );
            let mut dec = vec![0u8; raw.len()];
            let mut dec_len: usize = 0;
            let ok_d = Decompress(
                dh,
                comp.as_ptr(),
                comp.len(),
                dec.as_mut_ptr(),
                dec.len(),
                &mut dec_len,
            );
            CloseDecompressor(dh);
            assert!(ok_d != 0 && dec_len == raw.len(), "Decompress(LZMS) verify failed");
            assert!(dec == raw, "LZMS round-trip mismatch");
            comp
        }
    }
}

fn main() {
    #[cfg(windows)]
    {
        use std::path::PathBuf;

        let mut res = winres::WindowsResource::new();
        res.set_icon("app.ico");
        res.set("ProductName", "Anti-Deadzone Manager Setup");
        res.set("FileDescription", "Anti-Deadzone Manager Installer");
        let ver_u64 = (1u64 << 48) | (1u64 << 32) | (5u64 << 16) | 1u64;
        res.set_version_info(winres::VersionInfo::FILEVERSION, ver_u64);
        res.set_version_info(winres::VersionInfo::PRODUCTVERSION, ver_u64);
        res.set("FileVersion", "1.1.5.1");
        res.set("ProductVersion", "1.1.5.1");
        res.set("OriginalFilename", "Anti-Deadzone Manager Setup.exe");
        if std::env::var("PROFILE").as_deref() == Ok("release") {
            res.set_manifest(
                r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="requireAdministrator" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>"#,
            );
        }
        res.compile().expect("failed to compile Windows resource");

        let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
        let pick = |repo_rel: &str, scratch_rel: &str| {
            let p = manifest_dir.join(repo_rel);
            if p.is_file() {
                p
            } else {
                manifest_dir.join(scratch_rel)
            }
        };
        let inputs = [
            pick(
                "../manager/target/release/Anti-Deadzone-Manager.exe",
                "../antideadzone-rust/target/release/Anti-Deadzone-Manager.exe",
            ),
            pick(
                "../dlls/AntiDeadzone.x64.dll",
                "../antideadzone-app/dlls/AntiDeadzone.x64.dll",
            ),
            pick(
                "../dlls/AntiDeadzone.x86.dll",
                "../antideadzone-app/dlls/AntiDeadzone.x86.dll",
            ),
            pick(
                "../dlls/AntiDeadzone.WGI.x64.dll",
                "../antideadzone-app/dlls/AntiDeadzone.WGI.x64.dll",
            ),
            pick(
                "../dlls/AntiDeadzone.WGI.x86.dll",
                "../antideadzone-app/dlls/AntiDeadzone.WGI.x86.dll",
            ),
            pick(
                "../dlls/AntiDeadzone.DInput8.x64.dll",
                "../antideadzone-app/dlls/AntiDeadzone.DInput8.x64.dll",
            ),
            pick(
                "../dlls/AntiDeadzone.DInput8.x86.dll",
                "../antideadzone-app/dlls/AntiDeadzone.DInput8.x86.dll",
            ),
            pick(
                "../dlls/AntiDeadzone.XInput910.x64.dll",
                "../antideadzone-app/dlls/AntiDeadzone.XInput910.x64.dll",
            ),
            pick(
                "../dlls/AntiDeadzone.XInput910.x86.dll",
                "../antideadzone-app/dlls/AntiDeadzone.XInput910.x86.dll",
            ),
        ];

        let mut raw = Vec::new();
        let mut lens = [0usize; 9];
        for (i, p) in inputs.iter().enumerate() {
            println!("cargo:rerun-if-changed={}", p.display());
            let bytes = std::fs::read(p)
                .unwrap_or_else(|e| panic!("failed reading {}: {e}", p.display()));
            lens[i] = bytes.len();
            raw.extend_from_slice(&bytes);
        }

        let comp = lzms::compress_and_verify(&raw);
        let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
        std::fs::write(out_dir.join("payload.lzms"), &comp)
            .expect("failed writing payload.lzms");
        // Also emit the self-contained ADZU v2 update bundle (9 files) for fast in-app updates (~1 MB).
        if std::env::var("PROFILE").as_deref() == Ok("release") {
            let mut bundle = Vec::with_capacity(44 + comp.len());
            bundle.extend_from_slice(b"ADZU");
            bundle.extend_from_slice(&2u32.to_le_bytes());
            for len in lens {
                bundle.extend_from_slice(&(len as u32).to_le_bytes());
            }
            bundle.extend_from_slice(&comp);
            let target_rel = manifest_dir.join("target/release");
            let _ = std::fs::create_dir_all(&target_rel);
            std::fs::write(target_rel.join("Anti-Deadzone-Manager-Update.bin"), &bundle)
                .expect("failed writing Anti-Deadzone-Manager-Update.bin");
        }
        let meta = format!(
            "const PAYLOAD_LZMS: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/payload.lzms\"));\n\
             const PAYLOAD_LENS: [usize; 9] = [{}, {}, {}, {}, {}, {}, {}, {}, {}];\n",
            lens[0], lens[1], lens[2], lens[3], lens[4], lens[5], lens[6], lens[7], lens[8]
        );
        std::fs::write(out_dir.join("payload_meta.rs"), meta)
            .expect("failed writing payload_meta.rs");
    }
}
