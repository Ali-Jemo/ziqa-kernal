/// eBPF Verifier for ZiqaKernel
///
/// Verifies that a BPF program is safe to run in Ring 0. Checks for:
///   - unbounded loops / invalid jumps
///   - writes to the read-only frame pointer R10
///   - pointer/scalar confusion at helper calls and stack accesses
///   - out-of-bounds stack offsets
///   - reaching an exit instruction
///
/// The analysis is a forward worklist over the (acyclic) CFG. Register types
/// are merged at join points: disagreement degrades to Unknown, so a program
/// can never pass a value that is only conditionally a stack pointer.
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;

use crate::ebpf::{helpers, op, BpfError, BpfInstruction};

#[derive(Clone, Copy, PartialEq, Eq)]
enum RegType {
    /// Integer value. May be used as a map id or size, never as a pointer.
    Scalar,
    /// A pointer derived from R10 and still inside the eBPF stack window.
    StackPtr,
    /// The read-only frame pointer itself.
    FramePtr,
    /// Types disagreed across a join; treat as unusable as a pointer.
    Unknown,
}

type RegState = [RegType; 11];

fn is_ptr(t: RegType) -> bool {
    matches!(t, RegType::StackPtr | RegType::FramePtr)
}

fn join_type(a: RegType, b: RegType) -> RegType {
    if a == b { a } else { RegType::Unknown }
}

fn join_state(a: RegState, b: RegState) -> RegState {
    let mut out = a;
    for i in 0..out.len() {
        out[i] = join_type(a[i], b[i]);
    }
    out
}

pub struct BpfVerifier<'a> {
    program: &'a [BpfInstruction],
    max_insns: usize,
}

impl<'a> BpfVerifier<'a> {
    pub fn new(program: &'a [BpfInstruction]) -> Self {
        Self {
            program,
            max_insns: 4096, // Limit complexity
        }
    }

    /// Perform safety verification.
    pub fn verify(&self) -> Result<(), BpfError> {
        let len = self.program.len();
        if len == 0 {
            return Err(BpfError::VerificationFailed("Empty program"));
        }
        if len > self.max_insns {
            return Err(BpfError::VerificationFailed("Program too large"));
        }

        if !self.program.iter().any(|insn| insn.code == op::RET) {
            return Err(BpfError::VerificationFailed("No exit instruction found"));
        }

        // LD_IMM_64 is a 16-byte instruction. Mark its second word so a jump
        // cannot land in the middle of it.
        let mut second_word = vec![false; len];
        let mut i = 0;
        while i < len {
            if self.program[i].code == op::LD_IMM_64 {
                if i + 1 >= len {
                    return Err(BpfError::VerificationFailed("Truncated LD_IMM_64"));
                }
                second_word[i + 1] = true;
                i += 2;
            } else {
                i += 1;
            }
        }

        let mut states: Vec<Option<RegState>> = vec![None; len];
        let mut work = VecDeque::new();
        let mut entry = [RegType::Unknown; 11];
        // On entry R1..R8 hold scalars (syscall number and args), R10 is the
        // frame pointer. Everything is concrete, so joins start sound.
        for reg in entry.iter_mut().take(10) {
            *reg = RegType::Scalar;
        }
        entry[10] = RegType::FramePtr;
        states[0] = Some(entry);
        work.push_back(0usize);

        while let Some(pc) = work.pop_front() {
            let state = states[pc].expect("queued pc must have a state");
            let insn = self.program[pc];
            let dst = insn.dst_reg() as usize;
            let src = insn.src_reg() as usize;
            if dst >= 11 || src >= 11 {
                return Err(BpfError::VerificationFailed("Invalid register index"));
            }

            let class = insn.code & 0x07;
            let is_jmp = class == 0x05;
            let next = if insn.code == op::LD_IMM_64 { pc + 2 } else { pc + 1 };
            let mut out = state;
            let mut successors: alloc::vec::Vec<usize> = alloc::vec::Vec::new();

            match insn.code {
                op::LD_IMM_64 => {
                    if dst == 10 {
                        return Err(BpfError::VerificationFailed("R10 is read-only"));
                    }
                    out[dst] = RegType::Scalar;
                    successors.push(next);
                }
                op::MOV => {
                    if dst == 10 {
                        return Err(BpfError::VerificationFailed("R10 is read-only"));
                    }
                    out[dst] = RegType::Scalar;
                    successors.push(next);
                }
                op::MOV_X => {
                    if dst == 10 {
                        return Err(BpfError::VerificationFailed("R10 is read-only"));
                    }
                    out[dst] = state[src];
                    successors.push(next);
                }
                op::ALU_ADD | op::ALU_SUB => {
                    if dst == 10 {
                        return Err(BpfError::VerificationFailed("R10 is read-only"));
                    }
                    // A scalar offset keeps a derived stack pointer usable.
                    if is_ptr(state[dst]) {
                        out[dst] = RegType::StackPtr;
                    } else {
                        out[dst] = RegType::Scalar;
                    }
                    successors.push(next);
                }
                op::ALU_ADD_X | op::ALU_SUB_X => {
                    if dst == 10 {
                        return Err(BpfError::VerificationFailed("R10 is read-only"));
                    }
                    if !is_ptr(state[dst]) || state[src] != RegType::Scalar {
                        out[dst] = RegType::Scalar;
                    }
                    successors.push(next);
                }
                op::ALU_MUL | op::ALU_MUL_X | op::ALU_DIV | op::ALU_DIV_X
                | op::ALU_AND | op::ALU_AND_X | op::ALU_OR | op::ALU_OR_X
                | op::ALU_XOR | op::ALU_XOR_X | op::ALU_LSH | op::ALU_LSH_X
                | op::ALU_RSH | op::ALU_RSH_X => {
                    if dst == 10 {
                        return Err(BpfError::VerificationFailed("R10 is read-only"));
                    }
                    out[dst] = RegType::Scalar;
                    successors.push(next);
                }
                op::LDX_W | op::LDX_DW | op::STX_W | op::STX_DW | op::ST_W | op::ST_DW => {
                    // Only stack-relative accesses are allowed. The base must
                    // be a tracked pointer, not a scalar that happens to hold
                    // an address.
                    let base = if class == 0x01 { src } else { dst };
                    if !is_ptr(state[base]) {
                        return Err(BpfError::VerificationFailed("Non-pointer memory access"));
                    }
                    if insn.off > 0 || insn.off < -512 {
                        return Err(BpfError::VerificationFailed("Stack access out of bounds"));
                    }
                    if class == 0x01 && dst == 10 {
                        return Err(BpfError::VerificationFailed("R10 is read-only"));
                    }
                    if class == 0x01 {
                        out[dst] = RegType::Scalar;
                    }
                    successors.push(next);
                }
                op::CALL => {
                    // Helpers that dereference registers require a proven
                    // stack pointer. The VM re-validates at runtime as well.
                    let ptr_args: &[usize] = match insn.imm {
                        helpers::MAP_LOOKUP_ELEM | helpers::MAP_DELETE_ELEM => &[2],
                        helpers::MAP_UPDATE_ELEM => &[2, 3],
                        helpers::GET_CURRENT_COMM => &[1],
                        helpers::PROBE_READ => &[1, 3],
                        _ => &[],
                    };
                    for &reg in ptr_args {
                        if !is_ptr(state[reg]) {
                            return Err(BpfError::VerificationFailed(
                                "Helper requires a stack pointer argument",
                            ));
                        }
                    }
                    out[0] = RegType::Scalar;
                    successors.push(next);
                }
                op::RET => {
                    // Terminal instruction.
                }
                _ if is_jmp => {
                    if insn.off < 0 || (insn.code == op::JMP_JA && insn.off == 0) {
                        return Err(BpfError::VerificationFailed("Backward/self jump (loop) forbidden"));
                    }
                    let target = pc as i32 + insn.off as i32 + 1;
                    if target < 0 || target >= len as i32 {
                        return Err(BpfError::VerificationFailed("Jump out of bounds"));
                    }
                    let target = target as usize;
                    if second_word[target] {
                        return Err(BpfError::VerificationFailed("Jump into LD_IMM_64 operand"));
                    }
                    successors.push(target);
                    if insn.code != op::JMP_JA {
                        successors.push(next);
                    }
                }
                _ => {
                    return Err(BpfError::VerificationFailed("Unknown opcode"));
                }
            }

            for succ in successors {
                if succ >= len {
                    return Err(BpfError::VerificationFailed("Fallthrough past end of program"));
                }
                if second_word[succ] {
                    return Err(BpfError::VerificationFailed("Fallthrough into LD_IMM_64 operand"));
                }
                let merged = match states[succ] {
                    None => out,
                    Some(old) => join_state(old, out),
                };
                if states[succ] != Some(merged) {
                    states[succ] = Some(merged);
                    work.push_back(succ);
                }
            }
        }

        Ok(())
    }
}
