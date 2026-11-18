// The Seal comes only from `Seal::take`, once per process.
use log10_kernel::seal::Seal;

fn main() {
    let _s = Seal { 0: () };
}
