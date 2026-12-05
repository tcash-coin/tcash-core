//! NVIDIA GPUs, for GPU mining with `tcash-nheqminer-cuda` (PLAN-ONBOARDING §5, §7.1): found
//! with the driver's `nvidia-smi`, which also reports the driver's version and the newest CUDA
//! version it supports. No CUDA library is loaded here.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;

use crate::error::{Error, ErrorCode, Result};

/// The driver tool that lists NVIDIA GPUs.
pub const NVIDIA_SMI: &str = "nvidia-smi";

/// The oldest CUDA version (as `nvidia-smi` reports the driver's support) that runs
/// `tcash-nheqminer-cuda`: it is built with CUDA 12 (release/Dockerfile.build-cuda), which needs a
/// driver that supports CUDA 12.0 or newer (Linux driver 525.60.13 or newer).
pub const MIN_CUDA: (u32, u32) = (12, 0);

/// The compute capabilities `tcash-nheqminer-cuda` runs on: 5.0 (Maxwell) and newer. It carries
/// GPU code for Maxwell, Pascal, Volta, Turing, Ampere, Ada and Hopper (sm_50 to sm_90) and PTX for
/// compute_90, which the driver compiles for newer GPUs (release/build-cuda-in-container.sh);
/// CUDA 12 can't build for anything older than Maxwell (CHANGES GPU1).
pub const SUPPORTED_COMPUTE: std::ops::RangeFrom<(u32, u32)> = (5, 0)..;

/// Which GPUs the GPU miner supports, for people.
pub const SUPPORTED_GPUS: &str = "compute capability 5.0 or newer: Maxwell (GeForce GTX 9xx) and every later NVIDIA GPU (GTX 10xx, RTX 20xx to 50xx, Tesla, Quadro, A100, H100…)";

/// The CUDA runtime the GPU miner loads: it is linked dynamically and comes from the user's CUDA
/// installation, not from the GPU package (PLAN P44).
pub const CUDART: &str = "libcudart.so.12";

/// The CUDA version the GPU miner is built with: its CUDA runtime must be this or newer
/// (release/Dockerfile.build-cuda).
pub const BUILD_CUDA: &str = "12.6";

/// Where the GPU miner looks for [`CUDART`] besides `LD_LIBRARY_PATH` and the system's library
/// cache: its RUNPATH (infra/nheqminer/CMakeLists.txt).
pub const CUDART_RUNPATH: [&str; 2] = ["/usr/local/cuda/lib64", "/usr/local/cuda-12/lib64"];

/// How to install the CUDA runtime, for people.
pub const CUDART_HINT: &str = "install the NVIDIA CUDA runtime 12.6 or newer (CUDA 12.x): e.g. from NVIDIA's CUDA repository `sudo apt install cuda-cudart-12-6` (or any newer cuda-cudart-12-*), or your distribution's libcudart12 package, or the CUDA Toolkit 12.x; if it is installed in another directory, add that directory to LD_LIBRARY_PATH";

/// One GPU.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Gpu {
    /// The CUDA device index (`-cd` for the miner).
    pub index: u32,
    /// Its name, e.g. `NVIDIA GeForce RTX 3080`.
    pub name: String,
    /// Its CUDA compute capability, e.g. `6.1` (`None`: the driver didn't say).
    pub compute_cap: Option<String>,
}

impl Gpu {
    /// Whether `tcash-nheqminer-cuda` runs on it ([`SUPPORTED_COMPUTE`]); `None` if unknown.
    pub fn supported(&self) -> Option<bool> {
        let cap = parse_version(self.compute_cap.as_deref()?)?;
        Some(SUPPORTED_COMPUTE.contains(&cap))
    }

    fn label(&self) -> String {
        match &self.compute_cap {
            Some(c) => format!("{}: {} (compute {c})", self.index, self.name),
            None => format!("{}: {}", self.index, self.name),
        }
    }
}

/// What the NVIDIA driver reports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Nvidia {
    /// The GPUs.
    pub gpus: Vec<Gpu>,
    /// The driver version, e.g. `550.54.14`.
    pub driver_version: Option<String>,
    /// The newest CUDA version the driver supports, e.g. `12.4`.
    pub cuda_version: Option<String>,
}

impl Nvidia {
    /// Whether the driver supports [`MIN_CUDA`].
    pub fn cuda_ok(&self) -> bool {
        self.cuda_version
            .as_deref()
            .and_then(parse_version)
            .is_some_and(|v| v >= MIN_CUDA)
    }

    /// The GPUs the GPU miner can use: supported ones, and those whose compute capability the
    /// driver didn't report (the miner then says itself if it can't).
    pub fn usable(&self) -> Vec<&Gpu> {
        self.gpus
            .iter()
            .filter(|g| g.supported() != Some(false))
            .collect()
    }

    /// The GPUs the GPU miner can't use (too new or too old), or `None` if it can use all.
    pub fn unsupported_note(&self) -> Option<String> {
        let bad: Vec<String> = self
            .gpus
            .iter()
            .filter(|g| g.supported() == Some(false))
            .map(Gpu::label)
            .collect();
        (!bad.is_empty()).then(|| {
            format!(
                "not supported by the GPU miner: {} (it needs {SUPPORTED_GPUS})",
                bad.join(", ")
            )
        })
    }

    /// One line for people: GPUs, driver and CUDA.
    pub fn summary(&self) -> String {
        let names: Vec<String> = self.gpus.iter().map(Gpu::label).collect();
        format!(
            "{} NVIDIA GPU(s) ({}); driver {}, CUDA {}",
            self.gpus.len(),
            names.join(", "),
            self.driver_version.as_deref().unwrap_or("?"),
            self.cuda_version.as_deref().unwrap_or("?")
        )
    }
}

/// `nvidia-smi` on the PATH, if any.
pub fn find_nvidia_smi() -> Option<PathBuf> {
    find_on_path(NVIDIA_SMI)
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(crate::names::exe(name)))
        .find(|p| p.is_file())
}

/// Whether the GPU miner can load the CUDA runtime ([`CUDART`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cudart {
    /// The dynamic loader resolves it for the installed miner (`ldd`), to this file.
    Loadable(String),
    /// The dynamic loader can't find it for the installed miner (`ldd` says "not found").
    Missing,
    /// Found at this path in the places the loader searches (no installed miner, or no `ldd`).
    Found(String),
    /// Not found in those places (no installed miner, or no `ldd`): probably missing.
    NotFound,
    /// The installed miner doesn't load it (an older build that includes it).
    NotUsed,
}

impl Cudart {
    /// Whether the miner can't run for want of it: certainly ([`Cudart::Missing`]) or probably.
    pub fn missing(&self) -> bool {
        matches!(self, Cudart::Missing | Cudart::NotFound)
    }
}

/// Whether `miner` (the installed GPU miner, if any) can load [`CUDART`]: asks the dynamic loader
/// (`ldd` on the PATH) when there is a miner, else looks where the loader would.
pub fn cudart(miner: Option<&Path>) -> Cudart {
    if let (Some(miner), Some(ldd)) = (miner, find_on_path("ldd"))
        && let Some(found) = cudart_from_ldd(&ldd, miner)
    {
        return found;
    }
    search_cudart(&cudart_dirs())
}

/// `ldd miner`'s answer for [`CUDART`]; `None` if `ldd` can't tell (not a dynamic executable).
pub fn cudart_from_ldd(ldd: &Path, miner: &Path) -> Option<Cudart> {
    let out = Command::new(ldd).arg(miner).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(parse_ldd(&String::from_utf8_lossy(&out.stdout)))
}

/// Parses `ldd`'s output for [`CUDART`].
pub fn parse_ldd(text: &str) -> Cudart {
    for line in text.lines() {
        let Some((lib, target)) = line.trim().split_once("=>") else {
            continue;
        };
        if lib.trim() != CUDART {
            continue;
        }
        let target = target.trim();
        if target.starts_with("not found") {
            return Cudart::Missing;
        }
        let path = target.split(" (").next().unwrap_or(target).trim();
        return Cudart::Loadable(path.to_string());
    }
    Cudart::NotUsed
}

/// The directories the dynamic loader searches for [`CUDART`] here: `LD_LIBRARY_PATH`, the
/// miner's RUNPATH, those in the system's library cache (`ldconfig -p`), and the default ones.
fn cudart_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("LD_LIBRARY_PATH")
        .map(|v| std::env::split_paths(&v).collect())
        .unwrap_or_default();
    dirs.extend(CUDART_RUNPATH.iter().map(PathBuf::from));
    let ldconfig = ["/sbin/ldconfig", "/usr/sbin/ldconfig"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .or_else(|| find_on_path("ldconfig"));
    if let Some(ldconfig) = ldconfig
        && let Ok(out) = Command::new(ldconfig).arg("-p").output()
    {
        dirs.extend(parse_ldconfig(&String::from_utf8_lossy(&out.stdout)));
    }
    dirs.extend(
        [
            "/lib/x86_64-linux-gnu",
            "/usr/lib/x86_64-linux-gnu",
            "/lib64",
            "/usr/lib64",
            "/lib",
            "/usr/lib",
        ]
        .iter()
        .map(PathBuf::from),
    );
    dirs
}

/// The directories of [`CUDART`] in `ldconfig -p`'s output.
pub fn parse_ldconfig(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter(|l| l.trim_start().starts_with(&format!("{CUDART} ")))
        .filter_map(|l| l.split_once("=>"))
        .filter_map(|(_, p)| Path::new(p.trim()).parent().map(Path::to_path_buf))
        .collect()
}

/// The CUDA runtime version of the library at `path`, from the name of the file it resolves to
/// (`libcudart.so.12.6.77` → 12.6); `None` if the name doesn't say.
pub fn cudart_version(path: &Path) -> Option<(u32, u32)> {
    let real = std::fs::canonicalize(path).ok()?;
    let name = real.file_name()?.to_str()?;
    let version = name.strip_prefix("libcudart.so.")?;
    // `libcudart.so.12` alone doesn't give the minor version.
    if !version.contains('.') {
        return None;
    }
    parse_version(version)
}

/// The CUDA version the GPU miner is built with, as a number pair ([`BUILD_CUDA`]).
pub fn build_cuda() -> (u32, u32) {
    parse_version(BUILD_CUDA).unwrap_or((12, 0))
}

/// [`CUDART`] in the first of `dirs` that has it.
pub fn search_cudart(dirs: &[PathBuf]) -> Cudart {
    dirs.iter()
        .map(|d| d.join(CUDART))
        .find(|p| p.exists())
        .map(|p| Cudart::Found(p.display().to_string()))
        .unwrap_or(Cudart::NotFound)
}

/// The GPUs and driver, or `None` if there is no NVIDIA driver (no `nvidia-smi`).
pub fn detect() -> Result<Option<Nvidia>> {
    match find_nvidia_smi() {
        Some(p) => detect_with(&p).map(Some),
        None => Ok(None),
    }
}

/// Asks `nvidia_smi` for the GPUs, the driver version and its CUDA version.
pub fn detect_with(nvidia_smi: &Path) -> Result<Nvidia> {
    let run = |args: &[&str]| -> Result<String> {
        let out = Command::new(nvidia_smi)
            .args(args)
            .output()
            .map_err(|e| Error::io(nvidia_smi.display(), e))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            return Err(Error::new(
                ErrorCode::Unsupported,
                format!(
                    "{NVIDIA_SMI} failed: {}",
                    err.lines()
                        .chain(stdout.lines())
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or("no output")
                        .trim()
                ),
            )
            .hint("check that the NVIDIA driver is installed and loaded (run nvidia-smi)"));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    // `compute_cap` needs driver 510 or newer; an older one is listed without it (and fails the
    // CUDA check anyway).
    let (gpus, driver_version) = match run(&[
        "--query-gpu=index,name,driver_version,compute_cap",
        "--format=csv,noheader",
    ]) {
        Ok(list) => parse_gpu_list(&list, true),
        Err(_) => parse_gpu_list(
            &run(&[
                "--query-gpu=index,name,driver_version",
                "--format=csv,noheader",
            ])?,
            false,
        ),
    };
    let cuda_version = parse_cuda_version(&run(&[])?);
    Ok(Nvidia {
        gpus,
        driver_version,
        cuda_version,
    })
}

/// Parses `nvidia-smi --query-gpu=index,name,driver_version[,compute_cap] --format=csv,noheader`.
pub fn parse_gpu_list(text: &str, with_compute_cap: bool) -> (Vec<Gpu>, Option<String>) {
    let mut gpus = vec![];
    let mut driver = None;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let mut parts: Vec<&str> = line.split(',').map(str::trim).collect();
        let compute_cap = if with_compute_cap {
            match parts.pop() {
                Some(c) if parse_version(c).is_some() => Some(c.to_string()),
                Some(_) => None,
                None => continue,
            }
        } else {
            None
        };
        let [index, name @ .., version] = parts.as_slice() else {
            continue;
        };
        let Ok(index) = index.parse() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        gpus.push(Gpu {
            index,
            name: name.join(","),
            compute_cap,
        });
        driver.get_or_insert_with(|| version.to_string());
    }
    (gpus, driver)
}

/// The `CUDA Version: X.Y` in `nvidia-smi`'s header.
pub fn parse_cuda_version(text: &str) -> Option<String> {
    let rest = text.split("CUDA Version:").nth(1)?;
    let v: String = rest
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    parse_version(&v).map(|_| v)
}

fn parse_version(v: &str) -> Option<(u32, u32)> {
    let mut it = v.split('.');
    let major = it.next()?.parse().ok()?;
    let minor = it.next().unwrap_or("0").parse().ok()?;
    Some((major, minor))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "Tue Dec  1 10:00:00 2026\n\
+-----------------------------------------------------------------------------------------+\n\
| NVIDIA-SMI 550.54.14              Driver Version: 550.54.14      CUDA Version: 12.4     |\n\
|-----------------------------------------+------------------------+----------------------+\n";

    #[test]
    fn nvidia_smi_output_is_parsed() {
        let (gpus, driver) = parse_gpu_list(
            "0, NVIDIA GeForce RTX 3080, 550.54.14, 8.6\n1, Tesla P100-PCIE-16GB, 550.54.14, 6.0\n\n",
            true,
        );
        assert_eq!(
            gpus,
            vec![
                Gpu {
                    index: 0,
                    name: "NVIDIA GeForce RTX 3080".into(),
                    compute_cap: Some("8.6".into()),
                },
                Gpu {
                    index: 1,
                    name: "Tesla P100-PCIE-16GB".into(),
                    compute_cap: Some("6.0".into()),
                }
            ]
        );
        let (old, _) = parse_gpu_list("0, Quadro, P5000, 470.1\n", false);
        assert_eq!(old[0].name, "Quadro,P5000");
        assert_eq!(old[0].compute_cap, None);
        let (na, _) = parse_gpu_list("0, GPU, 550.1, [N/A]\n", true);
        assert_eq!(
            (na[0].name.as_str(), na[0].compute_cap.clone()),
            ("GPU", None)
        );
        assert_eq!(driver.as_deref(), Some("550.54.14"));
        assert_eq!(parse_cuda_version(HEADER).as_deref(), Some("12.4"));
        assert_eq!(parse_cuda_version("no header"), None);
        let (none, d) = parse_gpu_list("No devices were found\n", true);
        assert!(none.is_empty() && d.is_none());
    }

    #[test]
    fn maxwell_and_newer_are_used() {
        let gpu = |index, cap: Option<&str>| Gpu {
            index,
            name: format!("GPU {index}"),
            compute_cap: cap.map(String::from),
        };
        // GPU1: Volta and newer are supported since the port; older than Maxwell never.
        for (cap, ok) in [
            ("3.0", false),
            ("3.5", false),
            ("3.7", false),
            ("5.0", true),
            ("5.2", true),
            ("6.1", true),
            ("7.0", true),
            ("7.5", true),
            ("8.0", true),
            ("8.6", true),
            ("8.9", true),
            ("9.0", true),
            ("10.0", true),
            ("12.0", true),
        ] {
            assert_eq!(gpu(0, Some(cap)).supported(), Some(ok), "{cap}");
        }
        assert_eq!(gpu(0, None).supported(), None);
        let n = Nvidia {
            gpus: vec![
                gpu(0, Some("3.5")),
                gpu(1, Some("6.1")),
                gpu(2, None),
                gpu(3, Some("8.6")),
            ],
            driver_version: None,
            cuda_version: Some("12.4".into()),
        };
        let usable: Vec<u32> = n.usable().iter().map(|g| g.index).collect();
        assert_eq!(usable, [1, 2, 3]);
        let note = n.unsupported_note().unwrap();
        assert!(
            note.contains("0: GPU 0 (compute 3.5)")
                && note.contains("compute capability 5.0 or newer"),
            "{note}"
        );
        assert!(!note.contains("GPU 1") && !note.contains("GPU 3"));
        assert!(n.summary().contains("3: GPU 3 (compute 8.6)"));
        let all_ok = Nvidia {
            gpus: vec![gpu(1, Some("6.1")), gpu(3, Some("8.9"))],
            ..n
        };
        assert_eq!(all_ok.unsupported_note(), None);
    }

    #[test]
    fn ldd_and_ldconfig_output_is_parsed() {
        let found = "\tlinux-vdso.so.1 (0x00007ffd)\n\
            \tlibcuda.so.1 => /lib/x86_64-linux-gnu/libcuda.so.1 (0x00007f00)\n\
            \tlibcudart.so.12 => /usr/local/cuda/lib64/libcudart.so.12 (0x00007f01)\n";
        assert_eq!(
            parse_ldd(found),
            Cudart::Loadable("/usr/local/cuda/lib64/libcudart.so.12".into())
        );
        let missing = "\tlibcuda.so.1 => not found\n\tlibcudart.so.12 => not found\n";
        assert_eq!(parse_ldd(missing), Cudart::Missing);
        assert!(Cudart::Missing.missing() && Cudart::NotFound.missing());
        assert!(!Cudart::Loadable(String::new()).missing() && !Cudart::NotUsed.missing());
        // A build that includes the CUDA runtime (before GPU1) doesn't load it.
        assert_eq!(
            parse_ldd("\tlibcuda.so.1 => /lib/libcuda.so.1 (0x1)\n"),
            Cudart::NotUsed
        );
        let cache = "123 libs found in cache `/etc/ld.so.cache'\n\
            \tlibcudart.so.12 (libc6,x86-64) => /usr/local/cuda-12.6/targets/x86_64-linux/lib/libcudart.so.12\n\
            \tlibcudart.so.11.0 (libc6,x86-64) => /usr/lib/x86_64-linux-gnu/libcudart.so.11.0\n\
            \tlibcudart.so (libc6,x86-64) => /usr/lib/x86_64-linux-gnu/libcudart.so\n";
        assert_eq!(
            parse_ldconfig(cache),
            [PathBuf::from(
                "/usr/local/cuda-12.6/targets/x86_64-linux/lib"
            )]
        );
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        assert_eq!(search_cudart(&[a.clone(), b.clone()]), Cudart::NotFound);
        std::fs::write(b.join(CUDART), "").unwrap();
        assert_eq!(
            search_cudart(&[a, b.clone()]),
            Cudart::Found(b.join(CUDART).display().to_string())
        );
    }

    #[cfg(unix)]
    #[test]
    fn cudart_version_comes_from_the_file_name() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("libcudart.so.12.6.77");
        std::fs::write(&real, "").unwrap();
        let link = d.path().join(CUDART);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(cudart_version(&link), Some((12, 6)));
        assert!(cudart_version(&link).unwrap() >= build_cuda());
        let old = d.path().join("old");
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("libcudart.so.12.0.146"), "").unwrap();
        std::os::unix::fs::symlink(old.join("libcudart.so.12.0.146"), old.join(CUDART)).unwrap();
        assert!(cudart_version(&old.join(CUDART)).unwrap() < build_cuda());
        let bare = d.path().join("bare");
        std::fs::create_dir(&bare).unwrap();
        std::fs::write(bare.join(CUDART), "").unwrap();
        assert_eq!(cudart_version(&bare.join(CUDART)), None);
        assert_eq!(cudart_version(&d.path().join("missing")), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_fake_ldd_is_asked() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let ldd = d.path().join("ldd");
        let miner = d.path().join("miner");
        std::fs::write(&miner, "").unwrap();
        let write = |body: &str| {
            std::fs::write(&ldd, body).unwrap();
            std::fs::set_permissions(&ldd, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        write("#!/bin/sh\necho \"\tlibcudart.so.12 => not found\"\n");
        assert_eq!(cudart_from_ldd(&ldd, &miner), Some(Cudart::Missing));
        write("#!/bin/sh\necho \"\tlibcudart.so.12 => /opt/cuda/libcudart.so.12 (0x1)\"\n");
        assert_eq!(
            cudart_from_ldd(&ldd, &miner),
            Some(Cudart::Loadable("/opt/cuda/libcudart.so.12".into()))
        );
        // Not a dynamic executable: ldd can't tell.
        write("#!/bin/sh\necho '\tnot a dynamic executable' >&2; exit 1\n");
        assert_eq!(cudart_from_ldd(&ldd, &miner), None);
    }

    #[test]
    fn cuda_minimum() {
        let n = |v: &str| Nvidia {
            gpus: vec![],
            driver_version: None,
            cuda_version: Some(v.into()),
        };
        assert!(n("12.4").cuda_ok() && n("12.0").cuda_ok() && n("13.0").cuda_ok());
        assert!(!n("11.8").cuda_ok());
        assert!(
            !Nvidia {
                cuda_version: None,
                ..n("1")
            }
            .cuda_ok()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_fake_nvidia_smi_is_asked() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(NVIDIA_SMI);
        std::fs::write(
            &p,
            format!(
                "#!/bin/sh\nif [ $# -eq 0 ]; then printf '%s' '{HEADER}'; else echo '0, NVIDIA GeForce GTX 1080, 550.54.14, 6.1'; fi\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        let n = detect_with(&p).unwrap();
        assert_eq!(n.gpus.len(), 1);
        assert_eq!(n.cuda_version.as_deref(), Some("12.4"));
        assert!(n.cuda_ok());
        assert!(n.summary().contains("GTX 1080 (compute 6.1)"));
        // A driver without `compute_cap` (before 510): listed without it.
        std::fs::write(
            &p,
            "#!/bin/sh\ncase \"$*\" in *compute_cap*) echo 'Field \"compute_cap\" is not a valid field to query.' >&2; exit 2 ;; esac\n\
             echo '0, NVIDIA GeForce GTX 1080, 470.82.01'\n",
        )
        .unwrap();
        let n = detect_with(&p).unwrap();
        assert_eq!((n.gpus.len(), n.gpus[0].compute_cap.clone()), (1, None));
        std::fs::write(&p, "#!/bin/sh\necho 'NVIDIA-SMI has failed' >&2; exit 9\n").unwrap();
        assert_eq!(detect_with(&p).unwrap_err().code, ErrorCode::Unsupported);
    }
}
