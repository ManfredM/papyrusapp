//! REQ-PAP-363 / DET-PAP-357 (issue #1371): a listening session's audio,
//! kept beside its text so recognition can resume where it failed and a
//! stretch can be recognised again. Raw 16-bit little-endian mono PCM at
//! 16 kHz; sample *n* of the file is session sample *n*. Owner-only, never
//! logged, never sent anywhere (REQ-PAP-165's ambient exception).
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub(crate) struct AudioLog {
    path: PathBuf,
    file: Option<std::fs::File>,
    /// Samples in the file.
    len: u64,
}

/// The audio log beside a session file: `<document id>.audio`.
pub(crate) fn path_for(session: &Path) -> PathBuf {
    session.with_extension("audio")
}

fn to_pcm16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16
}

impl AudioLog {
    /// The log at `path`, empty if it does not exist yet. A file cut short
    /// mid-sample by a crash counts only its whole samples.
    pub(crate) fn open(path: PathBuf) -> Self {
        let len = std::fs::metadata(&path).map_or(0, |meta| meta.len() / 2);
        Self {
            path,
            file: None,
            len,
        }
    }

    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    fn writer(&mut self) -> Result<&mut std::fs::File, String> {
        if self.file.is_none() {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut options = std::fs::OpenOptions::new();
            options.read(true).write(true).create(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&self.path).map_err(|e| e.to_string())?;
            // Drop a half-written trailing byte so samples stay aligned.
            file.set_len(self.len * 2).map_err(|e| e.to_string())?;
            file.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
            self.file = Some(file);
        }
        Ok(self.file.as_mut().expect("audio log file"))
    }

    /// Append samples at the end; the log then holds `len() + pcm.len()`.
    pub(crate) fn append(&mut self, pcm: &[f32]) -> Result<(), String> {
        if pcm.is_empty() {
            return Ok(());
        }
        let bytes: Vec<u8> = pcm
            .iter()
            .flat_map(|&sample| to_pcm16(sample).to_le_bytes())
            .collect();
        let file = self.writer()?;
        file.write_all(&bytes).map_err(|e| e.to_string())?;
        self.len += pcm.len() as u64;
        Ok(())
    }

    /// The samples of `range` that the log holds, as f32.
    pub(crate) fn read(&self, range: std::ops::Range<u64>) -> Result<Vec<f32>, String> {
        let end = range.end.min(self.len);
        if range.start >= end {
            return Ok(Vec::new());
        }
        let mut file = std::fs::File::open(&self.path).map_err(|e| e.to_string())?;
        file.seek(SeekFrom::Start(range.start * 2))
            .map_err(|e| e.to_string())?;
        let mut bytes = vec![0u8; ((end - range.start) * 2) as usize];
        file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
        Ok(bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| f32::from(i16::from_le_bytes(*b)) / f32::from(i16::MAX))
            .collect())
    }

    /// Delete the file; the log is then empty.
    pub(crate) fn remove(&mut self) -> Result<(), String> {
        self.file = None;
        self.len = 0;
        match std::fs::remove_file(&self.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_833_audio_log() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-833
        // COUNTEREXAMPLE: the log drifts from the session clock, reads the
        // wrong stretch, is readable by others, or survives its removal.
        let dir = tempfile::tempdir().unwrap();
        let path = path_for(&dir.path().join("ambient-sessions").join("doc.json"));
        assert!(path.ends_with("ambient-sessions/doc.audio"));
        let mut log = AudioLog::open(path.clone());
        assert_eq!(log.len(), 0);
        assert!(log.read(0..10).unwrap().is_empty());
        let first: Vec<f32> = (0..1600).map(|i| (i as f32 / 1600.0) - 0.5).collect();
        log.append(&first).unwrap();
        log.append(&[0.25; 400]).unwrap();
        assert_eq!(log.len(), 2000);
        let back = log.read(100..200).unwrap();
        assert_eq!(back.len(), 100);
        for (got, want) in back.iter().zip(&first[100..200]) {
            assert!((got - want).abs() <= 1.0 / 32_767.0, "{got} vs {want}");
        }
        assert_eq!(log.read(1990..5000).unwrap().len(), 10, "only what exists");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // A crash mid-sample: only whole samples count, and appending realigns.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(&[7]).unwrap();
        drop(file);
        let mut reopened = AudioLog::open(path.clone());
        assert_eq!(reopened.len(), 2000);
        reopened.append(&[0.5; 10]).unwrap();
        assert_eq!(reopened.len(), 2010);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 4020);
        assert!((reopened.read(2000..2001).unwrap()[0] - 0.5).abs() < 1e-4);
        reopened.remove().unwrap();
        assert!(!path.exists());
        assert_eq!(reopened.len(), 0);
        reopened.remove().unwrap();
    }
}
