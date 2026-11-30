//! Side-effect-free, reviewed model package manifests.
//!
//! The three decision manifests use the Hugging Face `tree/main?recursive=true&expand=true`
//! API: its `lfs.oid` and `lfs.size` are the SHA-256 and exact byte length. The selected
//! commits are artifact revisions, not moving `main` branches. Inspecting this catalog only
//! constructs strings; it never probes a server, loads a model, or starts a download.

use std::sync::LazyLock;

use crate::model_files;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PackageRole {
    Embedding,
    Decision,
    Ocr,
    Face,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    LinuxX86_64,
    LinuxAarch64,
    MacosAarch64,
}

pub const SUPPORTED_TARGETS: &[Target] = &[
    Target::LinuxX86_64,
    Target::LinuxAarch64,
    Target::MacosAarch64,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub id: &'static str,
    pub url: String,
    pub destination_name: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
    /// Publisher repository in Hugging Face's `owner/repository` form.
    pub source: &'static str,
    /// Full immutable publisher commit, never a branch or tag.
    pub revision: &'static str,
}

impl Artifact {
    pub fn source_url(&self) -> String {
        format!("https://huggingface.co/{}", self.source)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct License {
    pub id: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeDependency {
    ExistingEmbeddingEngine,
    LlamaServer {
        /// Minimum llama.cpp build established by the publisher, when one is stated.
        minimum_build: Option<&'static str>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub id: &'static str,
    pub role: PackageRole,
    pub revision: &'static str,
    pub display_name: &'static str,
    pub artifacts: Vec<Artifact>,
    pub targets: &'static [Target],
    pub license: License,
    pub runtime_dependency: RuntimeDependency,
}

impl Package {
    pub fn total_bytes(&self) -> u64 {
        self.artifacts.iter().map(|artifact| artifact.bytes).sum()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DecisionModelId {
    #[default]
    D3LiteQ8,
    D1Omni600MQ8,
    D1Omni2BQ8,
}

impl DecisionModelId {
    pub const ALL: [Self; 3] = [Self::D3LiteQ8, Self::D1Omni600MQ8, Self::D1Omni2BQ8];

    pub const fn alias(self) -> &'static str {
        match self {
            Self::D3LiteQ8 => "d3-lite-q8",
            Self::D1Omni600MQ8 => "d1-omni-600m-q8",
            Self::D1Omni2BQ8 => "d1-omni-2b-q8",
        }
    }

    pub fn package(self) -> &'static Package {
        decision(self)
    }
}

static PACKAGES: LazyLock<Vec<Package>> = LazyLock::new(|| {
    let embedding_artifacts = model_files::ALL
            .into_iter()
            .map(|file| Artifact {
                id: file.name,
                url: file.url(),
                destination_name: file.name,
                bytes: file.bytes,
                sha256: file.sha256,
                source: model_files::REPOSITORY,
                revision: model_files::REVISION,
            })
            .collect();
        vec![
            Package {
                id: "embeddinggemma-2-q8",
                role: PackageRole::Embedding,
                revision: model_files::REVISION,
                display_name: "EmbeddingGemma 2 Q8_0",
                artifacts: embedding_artifacts,
                targets: SUPPORTED_TARGETS,
                license: License { id: "Apache-2.0" },
                runtime_dependency: RuntimeDependency::ExistingEmbeddingEngine,
            },
            decision_package(
                DecisionModelId::D3LiteQ8,
                "D3 Lite Q8_0",
                "ggml-org/vllm-d3-lite-GGUF",
                // Commit 0d544132 (2026-11-08), including both Q8 artifacts.
                "0d544132bc35075d6346013f56454ea6dc19e640",
                "vllm-d3-lite-Q8_0.gguf",
                1_082_017_408,
                "14e1d3ad398bdc245b5afe42e4e2a90e12b17fac699d3ab28c3b7632aaacc827",
                "mmproj-vllm-d3-lite-Q8_0.gguf",
                115_923_744,
                "40d3a061297657928dcb6ddc055f175bde582c3696483c1b70fc08c35b087255",
                License { id: "Apache-2.0" },
                None,
            ),
            decision_package(
                DecisionModelId::D1Omni600MQ8,
                "D1 Omni 600M Q8_0",
                "LiquidAI/d1-omni-600M-GGUF",
                // Commit 8eb2d2a1, whose two Q8 artifacts were verified by the Metal benchmark.
                "8eb2d2a1c5404bba8a34a88bd8e159c242197d51",
                "d1-omni-600M-Q8_0.gguf",
                407_207_584,
                "cd94463f4cac9c700ec6750df8df005bb6846de410e159d1f5e985e1171693d3",
                "mmproj-d1-omni-600M-Q8_0.gguf",
                262_791_232,
                "df887978550cdbb45f0f57d7b436a0f844689f9f561395a144ced500606c3a89",
                License { id: "LFM1.0" },
                None,
            ),
            decision_package(
                DecisionModelId::D1Omni2BQ8,
                "D1 Omni 2B Q8_0",
                "ggml-org/d1-Omni-2B-GGUF",
                // Commit 1e43a8ca, whose two Q8 artifacts were verified by the Metal benchmark.
                "1e43a8ca9fe01ebdeb0ec772b3cc06177d484af5",
                "d1-Omni-2B-Q8_0.gguf",
                1_846_241_408,
                "23b7c5e8cefd0f70308da55ea8dfa2d62e189dae016cb81bb1084139f6dcaa72",
                "mmproj-d1-Omni-2B-Q8_0.gguf",
                326_104_288,
                "dc0cb452226ca52d04351ab8055ad8d299126c7e68156b2fe651c9fbdda9ab30",
                License { id: "LFM1.0" },
                Some("b11960"),
            ),
    ]
});

/// The complete managed model catalog: one embedding and exactly three decision packages.
pub fn packages() -> &'static [Package] {
    &PACKAGES
}

#[allow(clippy::too_many_arguments)]
fn decision_package(
    id: DecisionModelId,
    display_name: &'static str,
    source: &'static str,
    revision: &'static str,
    model: &'static str,
    model_bytes: u64,
    model_sha256: &'static str,
    projector: &'static str,
    projector_bytes: u64,
    projector_sha256: &'static str,
    license: License,
    minimum_build: Option<&'static str>,
) -> Package {
    let artifact = |name, bytes, sha256| Artifact {
        id: name,
        url: format!("https://huggingface.co/{source}/resolve/{revision}/{name}"),
        destination_name: name,
        bytes,
        sha256,
        source,
        revision,
    };
    Package {
        id: id.alias(),
        role: PackageRole::Decision,
        revision,
        display_name,
        artifacts: vec![
            artifact(model, model_bytes, model_sha256),
            artifact(projector, projector_bytes, projector_sha256),
        ],
        targets: SUPPORTED_TARGETS,
        license,
        runtime_dependency: RuntimeDependency::LlamaServer { minimum_build },
    }
}

pub fn embedding() -> &'static Package {
    &packages()[0]
}

pub fn decision(id: DecisionModelId) -> &'static Package {
    packages()
        .iter()
        .find(|package| package.id == id.alias())
        .expect("every DecisionModelId has a reviewed package")
}

pub fn default_decision() -> &'static Package {
    decision(DecisionModelId::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_is_closed_and_defaults_to_d3_lite() {
        assert_eq!(DecisionModelId::default(), DecisionModelId::D3LiteQ8);
        assert_eq!(default_decision().id, "d3-lite-q8");
        assert_eq!(packages().len(), 4);
        let aliases: Vec<_> = DecisionModelId::ALL.into_iter().map(|id| decision(id).id).collect();
        assert_eq!(aliases, ["d3-lite-q8", "d1-omni-600m-q8", "d1-omni-2b-q8"]);
        for id in DecisionModelId::ALL {
            let package = decision(id);
            assert_eq!(package.artifacts.len(), 2);
            assert!(package.artifacts[0].destination_name.contains("Q8_0"));
            assert!(package.artifacts[1].destination_name.starts_with("mmproj-"));
            assert!(package.artifacts[1].destination_name.contains("Q8_0"));
            assert!(package.artifacts.iter().all(|artifact| artifact.url.contains(package.revision)));
            assert!(package.artifacts.iter().all(|artifact| artifact.bytes > 0));
            assert!(package.artifacts.iter().all(|artifact| artifact.sha256.len() == 64));
        }
        assert_eq!(decision(DecisionModelId::D3LiteQ8).license.id, "Apache-2.0");
        assert_eq!(decision(DecisionModelId::D1Omni600MQ8).license.id, "LFM1.0");
        assert_eq!(decision(DecisionModelId::D1Omni2BQ8).license.id, "LFM1.0");
    }

    #[test]
    fn embedding_reuses_the_engine_manifest() {
        let package = embedding();
        assert_eq!(package.revision, model_files::REVISION);
        assert_eq!(package.license.id, "Apache-2.0");
        assert_eq!(package.total_bytes(), model_files::ALL.iter().map(|file| file.bytes).sum::<u64>());
        for (artifact, file) in package.artifacts.iter().zip(model_files::ALL) {
            assert_eq!(artifact.destination_name, file.name);
            assert_eq!(artifact.bytes, file.bytes);
            assert_eq!(artifact.sha256, file.sha256);
            assert_eq!(artifact.url, file.url());
        }
    }

    #[test]
    fn exact_published_artifact_lengths_are_stable() {
        assert_eq!(default_decision().total_bytes(), 1_197_941_152);
        assert_eq!(decision(DecisionModelId::D1Omni600MQ8).total_bytes(), 669_998_816);
        assert_eq!(decision(DecisionModelId::D1Omni2BQ8).total_bytes(), 2_172_345_696);
        assert!(matches!(
            decision(DecisionModelId::D1Omni2BQ8).runtime_dependency,
            RuntimeDependency::LlamaServer { minimum_build: Some("b11960") }
        ));
    }
}
