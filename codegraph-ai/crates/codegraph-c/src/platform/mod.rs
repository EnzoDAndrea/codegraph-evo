// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Removes the test code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Platform detection and abstraction for C codebases
//!
//! This module provides automatic detection of the target platform (Linux, FreeBSD, Darwin)
//! based on source code patterns, and provides platform-specific configurations for parsing.

mod linux;

pub use linux::LinuxPlatform;

use std::collections::HashMap;

/// Detection pattern kind
#[derive(Debug, Clone, PartialEq)]
pub enum DetectionKind {
    /// Include directive pattern (e.g., "linux/")
    Include,
    /// Macro definition or usage
    Macro,
    /// Function call pattern
    FunctionCall,
    /// Type name pattern
    TypeName,
}

/// A pattern used to detect platform
#[derive(Debug, Clone)]
pub struct DetectionPattern {
    pub kind: DetectionKind,
    pub pattern: String,
    pub weight: f32,
}

impl DetectionPattern {
    pub fn include(pattern: &str, weight: f32) -> Self {
        Self {
            kind: DetectionKind::Include,
            pattern: pattern.to_string(),
            weight,
        }
    }

    pub fn macro_pattern(pattern: &str, weight: f32) -> Self {
        Self {
            kind: DetectionKind::Macro,
            pattern: pattern.to_string(),
            weight,
        }
    }

    pub fn function_call(pattern: &str, weight: f32) -> Self {
        Self {
            kind: DetectionKind::FunctionCall,
            pattern: pattern.to_string(),
            weight,
        }
    }

    pub fn type_name(pattern: &str, weight: f32) -> Self {
        Self {
            kind: DetectionKind::TypeName,
            pattern: pattern.to_string(),
            weight,
        }
    }
}

/// Category of callback functions in ops structures
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CallbackCategory {
    Init,
    Cleanup,
    Open,
    Close,
    Read,
    Write,
    Ioctl,
    Mmap,
    Poll,
    Probe,
    Remove,
    Suspend,
    Resume,
    Interrupt,
    Timer,
    Workqueue,
    Other,
}

/// Definition of an ops struct field
#[derive(Debug, Clone)]
pub struct OpsFieldDef {
    pub name: String,
    pub category: CallbackCategory,
}

/// Definition of an ops struct (like file_operations, pci_driver)
#[derive(Debug, Clone)]
pub struct OpsStructDef {
    pub struct_name: String,
    pub fields: Vec<OpsFieldDef>,
}

/// Header stub definitions - actual type definitions to inject
#[derive(Debug, Clone, Default)]
pub struct HeaderStubs {
    headers: HashMap<String, String>,
}

impl HeaderStubs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a stub for a header path
    pub fn add(&mut self, path: &str, content: &str) {
        self.headers.insert(path.to_string(), content.to_string());
    }

    /// Get stub content for all matching includes in source
    pub fn get_for_includes(&self, source: &str) -> String {
        let mut stubs = String::new();

        for line in source.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("#include") {
                // Extract header path from #include <path> or #include "path"
                if let Some(path) = Self::extract_include_path(trimmed) {
                    if let Some(stub) = self.headers.get(&path) {
                        stubs.push_str("/* Stub for ");
                        stubs.push_str(&path);
                        stubs.push_str(" */\n");
                        stubs.push_str(stub);
                        stubs.push('\n');
                    }
                }
            }
        }

        stubs
    }

    fn extract_include_path(line: &str) -> Option<String> {
        // Handle #include <path> and #include "path"
        let line = line.trim_start_matches("#include").trim();
        if line.starts_with('<') {
            line.strip_prefix('<')?.strip_suffix('>')
        } else if line.starts_with('"') {
            line.strip_prefix('"')?.strip_suffix('"')
        } else {
            None
        }
        .map(|s| s.to_string())
    }

    /// Check if stubs exist for a header
    pub fn has_stub(&self, path: &str) -> bool {
        self.headers.contains_key(path)
    }

    /// Get all available stub headers
    pub fn available_headers(&self) -> Vec<&str> {
        self.headers.keys().map(|s| s.as_str()).collect()
    }
}

/// Trait for platform-specific modules
pub trait PlatformModule: Send + Sync {
    /// Unique identifier for this platform
    fn id(&self) -> &'static str;

    /// Human-readable name
    fn name(&self) -> &'static str;

    /// Get detection patterns for this platform
    fn detection_patterns(&self) -> Vec<DetectionPattern>;

    /// Get header stubs for this platform
    fn header_stubs(&self) -> &HeaderStubs;

    /// Get attributes that should be stripped for this platform
    fn attributes_to_strip(&self) -> &[&'static str];

    /// Get ops struct definitions for callback resolution
    fn ops_structs(&self) -> &[OpsStructDef];

    /// Get call normalization mappings (platform-specific → unified)
    fn call_normalizations(&self) -> &HashMap<&'static str, &'static str>;
}

/// Detection result with confidence score
#[derive(Debug, Clone)]
pub struct DetectionResult {
    pub platform_id: String,
    pub confidence: f32,
    pub matched_patterns: Vec<String>,
}

/// Registry of available platforms
pub struct PlatformRegistry {
    platforms: Vec<Box<dyn PlatformModule>>,
}

impl Default for PlatformRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformRegistry {
    pub fn new() -> Self {
        let mut registry = Self {
            platforms: Vec::new(),
        };
        // Register default platforms
        registry.register(Box::new(LinuxPlatform::new()));
        registry
    }

    /// Register a platform module
    pub fn register(&mut self, platform: Box<dyn PlatformModule>) {
        self.platforms.push(platform);
    }

    /// Detect platform from source code
    pub fn detect(&self, source: &str) -> DetectionResult {
        let mut best_result = DetectionResult {
            platform_id: "generic".to_string(),
            confidence: 0.0,
            matched_patterns: Vec::new(),
        };

        for platform in &self.platforms {
            let result = self.score_platform(source, platform.as_ref());
            if result.confidence > best_result.confidence {
                best_result = result;
            }
        }

        best_result
    }

    /// Get a platform by ID
    pub fn get(&self, id: &str) -> Option<&dyn PlatformModule> {
        self.platforms
            .iter()
            .find(|p| p.id() == id)
            .map(|p| p.as_ref())
    }

    fn score_platform(&self, source: &str, platform: &dyn PlatformModule) -> DetectionResult {
        let mut total_weight = 0.0;
        let mut matched_patterns = Vec::new();

        let source_lower = source.to_lowercase();

        for pattern in platform.detection_patterns() {
            let matched = match pattern.kind {
                DetectionKind::Include => {
                    // Check for #include with this path
                    source.contains(&format!("#include <{}", pattern.pattern))
                        || source.contains(&format!("#include \"{}", pattern.pattern))
                }
                DetectionKind::Macro => {
                    // Check for macro usage or definition
                    source.contains(&pattern.pattern)
                }
                DetectionKind::FunctionCall => {
                    // Check for function call pattern
                    source.contains(&format!("{}(", pattern.pattern))
                }
                DetectionKind::TypeName => {
                    // Check for type usage (case-insensitive for some)
                    source_lower.contains(&pattern.pattern.to_lowercase())
                }
            };

            if matched {
                total_weight += pattern.weight;
                matched_patterns.push(pattern.pattern.clone());
            }
        }

        // Normalize confidence to 0.0-1.0 range (cap at 1.0)
        let confidence = (total_weight / 10.0).min(1.0);

        DetectionResult {
            platform_id: platform.id().to_string(),
            confidence,
            matched_patterns,
        }
    }
}
