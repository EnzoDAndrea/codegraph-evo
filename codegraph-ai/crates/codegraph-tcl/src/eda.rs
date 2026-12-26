// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Classifies EDA commands from plain argument strings instead of
//   tree-sitter nodes, and adds EdaData::add to record reads, writes and command registrations.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! EDA command classification tables and extraction

use std::collections::HashMap;
use std::sync::LazyLock;

/// Classified EDA command result
#[allow(dead_code)]
pub enum EdaCommand {
    DesignFileRead {
        file_type: String,
        path: String,
    },
    DesignFileWrite {
        file_type: String,
        path: String,
    },
    ToolFlowCommand {
        name: String,
        category: String,
    },
    ObjectQuery {
        name: String,
        collection_type: String,
    },
    CommandRegistration {
        name: String,
        usage: String,
    },
    CollectionIteration {
        variable: String,
        collection_cmd: String,
    },
    AttributeAccess {
        object: String,
        attribute: String,
    },
}

/// Accumulated EDA data during visitation
#[derive(Debug, Default)]
pub struct EdaData {
    pub design_reads: Vec<(String, String)>,
    pub design_writes: Vec<(String, String)>,
    pub registered_commands: Vec<(String, String)>,
}

impl EdaData {
    /// Design reads/writes and command registrations of a classified command.
    pub fn add(&mut self, command: EdaCommand) {
        match command {
            EdaCommand::DesignFileRead { file_type, path } => self.design_reads.push((file_type, path)),
            EdaCommand::DesignFileWrite { file_type, path } => self.design_writes.push((file_type, path)),
            EdaCommand::CommandRegistration { name, usage } => self.registered_commands.push((name, usage)),
            _ => {}
        }
    }
}

static DESIGN_READ_COMMANDS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    HashMap::from([
        ("read_verilog", "verilog"),
        ("read_sverilog", "systemverilog"),
        ("read_vhdl", "vhdl"),
        ("read_liberty", "liberty"),
        ("read_lib", "liberty"),
        ("read_def", "def"),
        ("read_lef", "lef"),
        ("read_db", "db"),
        ("read_spef", "spef"),
        ("read_sdc", "sdc"),
        ("read_parasitics", "parasitics"),
        ("read_saif", "saif"),
        ("read_sdf", "sdf"),
        ("read_upf", "upf"),
        ("read_file", "generic"),
    ])
});

static DESIGN_WRITE_COMMANDS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    HashMap::from([
        ("write_verilog", "verilog"),
        ("write_def", "def"),
        ("write_lef", "lef"),
        ("write_db", "db"),
        ("write_sdc", "sdc"),
        ("write_sdf", "sdf"),
        ("write_spef", "spef"),
        ("write", "generic"),
        ("write_file", "generic"),
        ("write_abstract_lef", "abstract_lef"),
        ("write_cdl", "cdl"),
    ])
});

static TOOL_FLOW_COMMANDS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    HashMap::from([
        // Synthesis
        ("compile", "synthesis"),
        ("compile_ultra", "synthesis"),
        ("link", "synthesis"),
        ("link_design", "synthesis"),
        ("elaborate", "synthesis"),
        ("uniquify", "synthesis"),
        ("set_dont_use", "synthesis"),
        ("set_dont_touch", "synthesis"),
        // Floorplanning
        ("initialize_floorplan", "floorplan"),
        ("make_tracks", "floorplan"),
        // Placement
        ("global_placement", "placement"),
        ("detailed_placement", "placement"),
        ("legalize_placement", "placement"),
        ("set_placement_padding", "placement"),
        ("check_placement", "placement"),
        ("place_opt", "placement"),
        // CTS
        ("clock_tree_synthesis", "cts"),
        ("clock_opt", "cts"),
        ("repair_clock_nets", "cts"),
        ("repair_clock_inverters", "cts"),
        // Routing
        ("global_route", "routing"),
        ("detailed_route", "routing"),
        ("route_opt", "routing"),
        ("route_zrt_auto", "routing"),
        ("set_routing_layers", "routing"),
        ("set_global_routing_layer_adjustment", "routing"),
        // Timing
        ("report_timing", "timing"),
        ("report_checks", "timing"),
        ("report_tns", "timing"),
        ("report_wns", "timing"),
        ("report_worst_slack", "timing"),
        ("report_clock_min_period", "timing"),
        ("report_clock_skew", "timing"),
        ("repair_timing", "timing"),
        ("repair_design", "timing"),
        ("recover_power", "timing"),
        ("estimate_parasitics", "timing"),
        ("extract_parasitics", "timing"),
        // Power
        ("analyze_power_grid", "power"),
        ("report_power", "power"),
        ("set_pdnsim_net_voltage", "power"),
        // Physical
        ("add_global_connection", "physical"),
        ("global_connect", "physical"),
        ("repair_tie_fanout", "physical"),
        ("density_fill", "physical"),
        ("tapcell", "physical"),
        // Verification
        ("check_design", "verification"),
        ("report_constraint", "verification"),
        ("report_area", "verification"),
        ("report_qor", "verification"),
    ])
});

static OBJECT_QUERY_COMMANDS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    HashMap::from([
        ("get_cells", "cell"),
        ("get_pins", "pin"),
        ("get_ports", "port"),
        ("get_nets", "net"),
        ("get_clocks", "clock"),
        ("get_lib_cells", "lib_cell"),
        ("get_lib_pins", "lib_pin"),
        ("get_registers", "register"),
        ("all_clocks", "clock"),
        ("all_inputs", "port"),
        ("all_outputs", "port"),
        ("all_registers", "register"),
        ("current_design", "design"),
        ("current_instance", "instance"),
    ])
});

/// OpenROAD namespace prefixes
const OPENROAD_PREFIXES: &[&str] = &[
    "sta::", "ord::", "gpl::", "cts::", "drt::", "rcx::", "pdn::", "rsz::", "par::", "ppl::",
    "tap::", "grt::", "mpl::", "rmp::", "psm::", "utl::",
];

pub fn is_openroad_namespaced(name: &str) -> bool {
    OPENROAD_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Strip namespace prefix from a command name for lookup
fn base_name(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

pub fn is_eda_command(name: &str) -> bool {
    let base = base_name(name);
    DESIGN_READ_COMMANDS.contains_key(base)
        || DESIGN_WRITE_COMMANDS.contains_key(base)
        || TOOL_FLOW_COMMANDS.contains_key(base)
        || OBJECT_QUERY_COMMANDS.contains_key(base)
        || base == "define_cmd_args"
        || base == "get_attribute"
        || base == "set_attribute"
        || base == "foreach_in_collection"
        || base == "sizeof_collection"
        || base == "add_to_collection"
        || base == "remove_from_collection"
        || base == "filter_collection"
        || base == "sort_collection"
        || base == "index_collection"
        || is_openroad_namespaced(name)
}

/// Classify an EDA command and extract structured data from its arguments (the source text
/// of each word after the name).
pub fn classify_eda_command(name: &str, args: Vec<String>) -> Option<EdaCommand> {
    let base = base_name(name);

    if let Some(&file_type) = DESIGN_READ_COMMANDS.get(base) {
        let path = find_file_argument(&args);
        return Some(EdaCommand::DesignFileRead {
            file_type: file_type.to_string(),
            path,
        });
    }

    if let Some(&file_type) = DESIGN_WRITE_COMMANDS.get(base) {
        let path = find_file_argument(&args);
        return Some(EdaCommand::DesignFileWrite {
            file_type: file_type.to_string(),
            path,
        });
    }

    if let Some(&category) = TOOL_FLOW_COMMANDS.get(base) {
        return Some(EdaCommand::ToolFlowCommand {
            name: name.to_string(),
            category: category.to_string(),
        });
    }

    if let Some(&collection_type) = OBJECT_QUERY_COMMANDS.get(base) {
        return Some(EdaCommand::ObjectQuery {
            name: name.to_string(),
            collection_type: collection_type.to_string(),
        });
    }

    match base {
        "define_cmd_args" => {
            let cmd_name = args.first().cloned().unwrap_or_default();
            let usage = args.get(1).cloned().unwrap_or_default();
            Some(EdaCommand::CommandRegistration {
                name: cmd_name.trim_matches('"').to_string(),
                usage: usage.trim_matches('{').trim_matches('}').to_string(),
            })
        }
        "foreach_in_collection" => {
            let variable = args.first().cloned().unwrap_or_default();
            let collection_cmd = args.get(1).cloned().unwrap_or_default();
            Some(EdaCommand::CollectionIteration {
                variable,
                collection_cmd,
            })
        }
        "get_attribute" | "set_attribute" => {
            let object = args.first().cloned().unwrap_or_default();
            let attribute = args.get(1).cloned().unwrap_or_default();
            Some(EdaCommand::AttributeAccess { object, attribute })
        }
        _ => {
            if is_openroad_namespaced(name) {
                Some(EdaCommand::ToolFlowCommand {
                    name: name.to_string(),
                    category: "openroad".to_string(),
                })
            } else {
                None
            }
        }
    }
}

/// Find the first argument that looks like a file path (doesn't start with -)
fn find_file_argument(args: &[String]) -> String {
    let mut skip_next = false;
    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if arg.starts_with('-') {
            // Flag with value: skip the next arg too
            skip_next = true;
            continue;
        }
        // This is a positional argument - likely a file path
        return arg.trim_matches('"').trim_matches('\'').to_string();
    }
    String::new()
}
