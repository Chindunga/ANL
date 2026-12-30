//! Modules written by hand: one instruction a line, its words in the order SPIR-V has them, `%name` for an identifier,
//! `1.5f` for a number, `"text"` for a name.
use std::collections::HashMap;

fn op(name: &str) -> u32 {
    let all = [
        ("Undef", 1), ("ExtInstImport", 11), ("MemoryModel", 14), ("EntryPoint", 15), ("ExecutionMode", 16), ("Capability", 17), ("TypeVoid", 19), ("TypeBool", 20), ("TypeInt", 21), ("TypeFloat", 22), ("TypeVector", 23),
        ("TypeImage", 25), ("TypeArray", 28), ("TypeRuntimeArray", 29), ("TypeStruct", 30), ("TypePointer", 32), ("TypeFunction", 33), ("Constant", 43), ("Function", 54), ("FunctionParameter", 55), ("FunctionEnd", 56), ("FunctionCall", 57),
        ("Variable", 59), ("Load", 61), ("Store", 62), ("AccessChain", 65), ("Decorate", 71), ("MemberDecorate", 72), ("CompositeExtract", 81), ("IAdd", 128), ("FAdd", 129), ("IEqual", 170), ("ULessThan", 176), ("DPdx", 207), ("ControlBarrier", 224), ("Phi", 245),
        ("LoopMerge", 246), ("SelectionMerge", 247), ("Label", 248), ("Branch", 249), ("BranchConditional", 250), ("Unreachable", 255), ("Return", 253),
    ];
    all.iter().find(|o| o.0 == name).unwrap_or_else(|| panic!("no {name}")).1
}

pub fn module(text: &str) -> Vec<u8> {
    let mut names: HashMap<String, u32> = HashMap::new();
    let mut body: Vec<u32> = Vec::new();
    for line in text.lines().map(|l| l.split("//").next().unwrap().trim()).filter(|l| !l.is_empty()) {
        let mut words = Vec::new();
        let mut parts = line.split_whitespace();
        let code = op(parts.next().unwrap());
        for p in parts {
            if let Some(n) = p.strip_prefix('%') { let next = names.len() as u32 + 1; words.push(*names.entry(n.into()).or_insert(next)); }
            else if let Some(t) = p.strip_prefix('"') {
                let mut b = t.trim_end_matches('"').as_bytes().to_vec();
                b.resize((b.len() / 4 + 1) * 4, 0);
                words.extend(b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())));
            }
            else if let Some(f) = p.strip_suffix('f') { words.push(f.parse::<f32>().unwrap().to_bits()); }
            else { words.push(p.parse().unwrap_or_else(|_| panic!("{p} in {line}"))); }
        }
        body.push((words.len() as u32 + 1) << 16 | code);
        body.extend(words);
    }
    [0x0723_0203, 0x0001_0300, 0, names.len() as u32 + 1, 0].into_iter().chain(body).flat_map(u32::to_le_bytes).collect()
}
