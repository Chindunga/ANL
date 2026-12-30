//! What the shader checker refuses, and what a shader that goes wrong while it runs leaves behind: nothing.
#[path = "shaders/asm.rs"]
mod asm;
use aurora_gfx::agx::{buffers::{BufferDesc, BufferHandle, BufferPool, Usage}, pipeline::*, resources::ImagePool, shader::{Error, Fault, Resource, Shader}, spirv::Stage, Capabilities, Format, SoftwareQueue};
use std::sync::Arc;

/// A compute shader over a buffer `{ uint n; uint v[]; }`, with `body` as what `main` does.
fn compute(group: &str, more: &str, body: &str) -> String {
    format!(r#"
        Capability 1
        MemoryModel 0 1
        EntryPoint 5 %main "main" %local %index
        ExecutionMode %main 17 {group}
        Decorate %local 11 29
        Decorate %index 11 27
        Decorate %list 6 4
        Decorate %block 3
        MemberDecorate %block 0 35 0
        MemberDecorate %block 1 35 4
        Decorate %data 34 0
        Decorate %data 33 0
        TypeVoid %void
        TypeFunction %fn %void
        TypeBool %bool
        TypeInt %uint 32 0
        TypeFloat %float 32
        Constant %uint %0 0
        Constant %uint %1 1
        Constant %uint %2 2
        Constant %uint %7 7
        Constant %uint %big 100000
        Constant %uint %barrier 264
        Constant %float %half 0.5f
        TypeVector %vec4 %float 4
        TypeRuntimeArray %list %uint
        TypeStruct %block %uint %list
        TypePointer %to_block 12 %block
        TypePointer %to_uint 12 %uint
        TypePointer %in_uint 1 %uint
        TypeVector %uvec3 %uint 3
        TypePointer %in_uvec3 1 %uvec3
        Variable %to_block %data 12
        Variable %in_uint %local 1
        Variable %in_uvec3 %index 1
        {more}
        Function %void %main 0 %fn
        Label %start
        {body}
        FunctionEnd"#)
}
fn parse(text: &str) -> Result<Shader, Error> { Shader::parse(&asm::module(text), Stage::Compute, "main") }

/// Runs it on six words of 9. What it said, and the words after it.
fn run(text: &str, steps: Option<u64>) -> (Result<u64, RunError>, Vec<u32>) {
    let shader = Arc::new(parse(text).unwrap());
    let (mut buffers, mut images) = (BufferPool::new(1 << 16), ImagePool::new(Capabilities::software(1 << 16), 1 << 16));
    let buffer = nines(&mut buffers);
    let layout = Arc::new(Layout::of(&[&shader]).unwrap());
    let group = Arc::new(Group::new(&layout, 0, &[(0, Bound::Buffer { buffer, offset: 0, bytes: None })], &buffers).unwrap());
    let mut queue = SoftwareQueue::default();
    if let Some(n) = steps { queue.limit_steps(n); }
    let said = queue.submit_dispatch(&Dispatch { pipeline: Arc::new(ComputePipeline::new(layout, shader).unwrap()), groups: vec![group], push: vec![], count: [1; 3] }, &mut images, &mut buffers);
    (said, read(&buffers, buffer))
}
fn nines(buffers: &mut BufferPool) -> BufferHandle {
    let b = buffers.create(BufferDesc { bytes: 24, usage: Usage::STORAGE.with(Usage::TRANSFER_DST).with(Usage::TRANSFER_SRC) }).unwrap();
    buffers.write(b, 0, &[9, 0, 0, 0].repeat(6)).unwrap();
    b
}
fn read(buffers: &BufferPool, b: BufferHandle) -> Vec<u32> {
    let mut to = [0; 24];
    buffers.read(b, 0, &mut to).unwrap();
    to.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
}
const FIRST: &str = "AccessChain %to_uint %n %data %0\nStore %n %7\n";

#[test]
fn a_shader_written_by_hand_runs() {
    let (said, words) = run(&compute("1 1 1", "", &format!("{FIRST} AccessChain %to_uint %v %data %1 %2\n IAdd %uint %sum %7 %2\n Store %v %sum\n Return")), None);
    assert_eq!((said, words), (Ok(1), vec![7, 9, 9, 9, 9, 9]));
}

#[test]
fn a_place_beyond_a_buffer_is_not_reached() {
    // Read: nothing. Written: nowhere.
    let (said, words) = run(&compute("1 1 1", "", "AccessChain %to_uint %far %data %1 %big\n Load %uint %x %far\n Store %far %7\n AccessChain %to_uint %n %data %0\n Store %n %x\n Return"), None);
    assert!(said.is_ok());
    assert_eq!(words[1..], [9; 5]);
    assert!(words[0] == 0 || words[0] == 9, "{words:?}");
}

#[test]
fn what_is_not_valid_is_refused() {
    let invalid = |more: &str, body: &str, op: u16, what: &str| {
        let got = parse(&compute("1 1 1", more, body)).map(|_| ());
        assert!(matches!(got, Err(Error::Invalid { op: o, .. }) if o == op), "{what}: {got:?}");
    };
    let either = "Load %uint %i %local\n IEqual %bool %first %i %0\n SelectionMerge %end 0\n BranchConditional %first %yes %end\n Label %yes\n";
    invalid("", &format!("{either} IAdd %uint %made %i %1\n Branch %end\n Label %end\n AccessChain %to_uint %n %data %0\n Store %n %made\n Return"), 62, "a value that one way does not make");
    invalid("", "IAdd %uint %a %b %1\n IAdd %uint %b %1 %1\n Return", 128, "a value before it is made");
    invalid("", "IAdd %uint %a %half %1\n Return", 128, "a number of another kind");
    invalid("", "IAdd %float %a %1 %1\n Return", 128, "a result of another kind");
    invalid("", "AccessChain %to_uint %n %data %0\n Store %n %half\n Return", 62, "a store of another type");
    invalid("", "AccessChain %to_uint %n %data %1\n Return", 65, "a pointer to another type");
    invalid("", "AccessChain %to_uint %n %data %2\n Return", 65, "a member that is not there");
    invalid("", "Store %local %1\n Return", 62, "a store to an input");
    invalid("", &format!("{either} Branch %end\n Label %end\n Phi %uint %p %1 %yes\n Return"), 245, "a choice that leaves out a way");
    invalid("", "Branch %nowhere", 249, "a way to nowhere");
    let again = |calls: &str| format!("Function %void %again 0 %fn\n Label %in\n {calls} Return\n FunctionEnd");
    assert!(parse(&compute("1 1 1", &again(""), "FunctionCall %void %y %again\n Return")).is_ok());
    invalid(&again("FunctionCall %void %x %main\n"), "FunctionCall %void %y %again\n Return", 54, "functions that call each other");
    invalid(&again("FunctionCall %void %x %again\n"), "FunctionCall %void %y %again\n Return", 54, "a function that calls itself");
}

#[test]
fn what_is_not_in_the_profile_is_refused_by_name() {
    let refused = |text: String, op: u16, what: &str| {
        let got = parse(&text).map(|_| ());
        assert!(matches!(got, Err(Error::Unsupported { op: o, .. }) if o == op), "{what}: {got:?}");
    };
    let good = compute("1 1 1", "", "Return");
    assert!(parse(&good).is_ok());
    refused(good.replace("Capability 1\n", "Capability 1\nCapability 2\n"), 17, "geometry shaders");
    refused(good.replace("MemoryModel 0 1", "MemoryModel 2 1"), 14, "physical addresses");
    refused(good.replace("TypeFloat %float 32", "TypeFloat %float 32\nTypeFloat %double 64"), 22, "64-bit numbers");
    refused(compute("1 1 1", "", "DPdx %float %d %half\n Return"), 207, "slopes where there are no pixels");
    for (group, ok) in [("16 8 8", true), ("16 8 9", false), ("65536 65536 1", false)] {
        assert_eq!(parse(&compute(group, "", "Return")).is_ok(), ok, "a group of {group}");
    }
    // An image that is written holds bytes, halves, or what the program gives; one that is only sampled says nothing of it.
    let image = |sampled, format| compute("1 1 1", &format!("TypeImage %image %float 1 0 0 0 {sampled} {format}\n TypePointer %to_image 0 %image\n Variable %to_image %both 0"), "Load %image %it %both\n Return")
        .replace("Decorate %data 34 0\n", "Decorate %data 34 0\n Decorate %both 34 0\n Decorate %both 33 3\n");
    for (format, held) in [(0, None), (2, Some(Format::Rgba16F)), (4, Some(Format::Rgba8))] {
        let s = parse(&image(2, format)).unwrap();
        let bound = s.bindings().iter().find(|b| b.binding == 3).map(|b| b.resource);
        assert_eq!(bound, Some(Resource::Image { read: false, write: false, format: held }), "{format}");
    }
    for format in [1, 3, 5, 21, 39, u32::MAX] { refused(image(2, format), 25, "numbers of another kind"); }
    assert!(parse(&image(1, 0)).is_ok());
    assert!(matches!(Shader::parse(&asm::module(&good), Stage::Compute, "other"), Err(Error::Entry)));
    assert!(matches!(Shader::parse(&asm::module(&good), Stage::Vertex, "main"), Err(Error::Entry)));
}

#[test]
fn a_shader_without_end_is_stopped_and_changes_nothing() {
    let forever = compute("1 1 1", "", &format!("{FIRST} Branch %head\n Label %head\n LoopMerge %out %next 0\n Branch %body\n Label %body\n Branch %next\n Label %next\n Branch %head\n Label %out\n Return"));
    for steps in [None, Some(1000)] {
        assert_eq!(run(&forever, steps), (Err(RunError::Shader { draw: 0, fault: Fault::Fuel }), vec![9; 6]));
    }
    assert_eq!(run(&compute("1 1 1", "", &format!("{FIRST} Unreachable")), None), (Err(RunError::Shader { draw: 0, fault: Fault::Unreachable }), vec![9; 6]));
}

#[test]
fn a_barrier_that_not_all_meet_is_a_fault_and_changes_nothing() {
    let some = |who: &str| compute("4 1 1", "", &format!("{FIRST} Load %uint %i %local\n {who}\n SelectionMerge %end 0\n BranchConditional %met %yes %end\n Label %yes\n ControlBarrier %2 %2 %barrier\n Branch %end\n Label %end\n Return"));
    assert_eq!(run(&some("IEqual %bool %met %i %0"), None), (Err(RunError::Shader { draw: 0, fault: Fault::Barrier }), vec![9; 6]));
    assert_eq!(run(&some("ULessThan %bool %met %i %7"), None), (Ok(1), vec![7, 9, 9, 9, 9, 9]));
}
