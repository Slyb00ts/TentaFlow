// =============================================================================
// File: mesh/gpu_class.rs
// Description: The hardware class of a card, as a model preset names it in
//              `requires_gpu`. One definition for the node's GPU list (what the
//              catalog shows) and for the deploy gate (what the node refuses).
// =============================================================================

use std::path::Path;

/// AMD's RDNA4 generation, both GFX12 chips: the cards TentaForge's AMD backend
/// drives. A card belongs by the target its kernel driver reports, never by a
/// list of products, so a card released later is admitted with no change here.
pub const AMD_RDNA4: &str = "amd-rdna4";

const AMD_VENDOR_ID: u32 = 0x1002;
/// KFD's `gfx_target_version` of the two RDNA4 chips (gfx1200, gfx1201).
const RDNA4_GFX_TARGETS: [u32; 2] = [120_000, 120_001];
/// Where the amdgpu driver lists the cards it offers for compute.
const KFD_TOPOLOGY: &str = "/sys/devices/virtual/kfd/kfd/topology/nodes";

/// One GPU node of a KFD topology.
struct KfdCard {
    vendor_id: u32,
    device_id: u32,
    gfx_target: u32,
}

impl KfdCard {
    fn class(&self) -> Option<&'static str> {
        (self.vendor_id == AMD_VENDOR_ID && RDNA4_GFX_TARGETS.contains(&self.gfx_target))
            .then_some(AMD_RDNA4)
    }
}

/// The GPU nodes under `topology`. A CPU node reports no target and is left
/// out; a topology that cannot be read lists none.
fn kfd_cards_in(topology: &Path) -> Vec<KfdCard> {
    let Ok(nodes) = std::fs::read_dir(topology) else {
        return Vec::new();
    };
    nodes
        .flatten()
        .filter_map(|node| std::fs::read_to_string(node.path().join("properties")).ok())
        .filter_map(|properties| {
            let value = |name: &str| {
                properties.lines().find_map(|line| {
                    let (key, value) = line.split_once(' ')?;
                    (key == name).then(|| value.trim().parse::<u32>().ok())?
                })
            };
            let card = KfdCard {
                vendor_id: value("vendor_id")?,
                device_id: value("device_id")?,
                gfx_target: value("gfx_target_version")?,
            };
            (card.gfx_target != 0).then_some(card)
        })
        .collect()
}

fn class_of_pci_device_in(topology: &Path, vendor_id: u32, device_id: u32) -> Option<&'static str> {
    kfd_cards_in(topology)
        .iter()
        .find(|card| card.vendor_id == vendor_id && card.device_id == device_id)
        .and_then(KfdCard::class)
}

fn classes_in(topology: &Path) -> Vec<&'static str> {
    let mut classes: Vec<&'static str> = kfd_cards_in(topology)
        .iter()
        .filter_map(KfdCard::class)
        .collect();
    classes.dedup();
    classes
}

/// The class of the card with this PCI vendor and device id on this machine,
/// if it has one. Every card of one device id is one chip, so the id is enough
/// to find its target.
pub fn of_pci_device(vendor_id: u32, device_id: u32) -> Option<String> {
    class_of_pci_device_in(Path::new(KFD_TOPOLOGY), vendor_id, device_id).map(str::to_string)
}

/// The classes of the cards under `topology` that `listed` (the class of every
/// GPU a list already holds) does not account for, one entry a card.
fn unlisted_in(topology: &Path, listed: &[Option<&str>]) -> Vec<&'static str> {
    let mut left: Vec<&str> = listed.iter().flatten().copied().collect();
    kfd_cards_in(topology)
        .iter()
        .filter_map(KfdCard::class)
        .filter(|class| match left.iter().position(|listed| listed == class) {
            Some(found) => {
                left.swap_remove(found);
                false
            }
            None => true,
        })
        .collect()
}

/// The classes of this machine's cards that a GPU list built from a graphics
/// stack does not hold: a machine with no Vulkan driver lists no adapter, and
/// its cards still serve.
pub fn unlisted(listed: &[Option<&str>]) -> Vec<&'static str> {
    unlisted_in(Path::new(KFD_TOPOLOGY), listed)
}

/// The name a card of `class` is listed under where no graphics stack names it.
pub fn display_name(class: &str) -> &'static str {
    match class {
        AMD_RDNA4 => "AMD Radeon (RDNA4)",
        _ => "GPU",
    }
}

/// Whether this machine has a card of `class`, read from the driver itself: the
/// deploy gate must not depend on a graphics stack the engine does not need.
pub fn local_machine_has(class: &str) -> bool {
    classes_in(Path::new(KFD_TOPOLOGY)).contains(&class)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(topology: &Path, index: u32, vendor: u32, device: u32, target: u32) {
        let dir = topology.join(index.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("properties"),
            format!(
                "cpu_cores_count 0\nsimd_count 2\nvendor_id {vendor}\ndevice_id {device}\n\
                 location_id 768\ndomain 0\ngfx_target_version {target}\n"
            ),
        )
        .unwrap();
    }

    /// A machine with a CPU node, two RDNA4 cards and an older integrated GPU:
    /// only the RDNA4 cards carry the class, found by their own device id.
    #[test]
    fn a_card_is_classed_by_the_target_its_driver_reports() {
        let dir = tempfile::tempdir().unwrap();
        node(dir.path(), 0, 0, 0, 0);
        node(dir.path(), 1, 0x1002, 0x7551, 120_001);
        node(dir.path(), 2, 0x1002, 0x7590, 120_000);
        node(dir.path(), 3, 0x1002, 0x164e, 100_306);

        assert_eq!(class_of_pci_device_in(dir.path(), 0x1002, 0x7551), Some(AMD_RDNA4));
        assert_eq!(class_of_pci_device_in(dir.path(), 0x1002, 0x7590), Some(AMD_RDNA4));
        assert_eq!(class_of_pci_device_in(dir.path(), 0x1002, 0x164e), None);
        assert_eq!(class_of_pci_device_in(dir.path(), 0x10de, 0x7551), None);
        assert_eq!(classes_in(dir.path()), vec![AMD_RDNA4]);
    }

    /// A card the graphics stack did not list is reported once, a card it did
    /// list is not reported again.
    #[test]
    fn a_card_no_graphics_stack_lists_is_still_reported() {
        let dir = tempfile::tempdir().unwrap();
        node(dir.path(), 0, 0, 0, 0);
        node(dir.path(), 1, 0x1002, 0x7551, 120_001);
        node(dir.path(), 2, 0x1002, 0x7551, 120_001);
        node(dir.path(), 3, 0x1002, 0x164e, 100_306);

        assert_eq!(unlisted_in(dir.path(), &[]), vec![AMD_RDNA4, AMD_RDNA4]);
        assert_eq!(
            unlisted_in(dir.path(), &[None, Some(AMD_RDNA4)]),
            vec![AMD_RDNA4]
        );
        assert!(unlisted_in(dir.path(), &[Some(AMD_RDNA4), Some(AMD_RDNA4)]).is_empty());
    }

    /// No RDNA4 card, and no KFD at all, are both "this machine has none".
    #[test]
    fn a_machine_without_such_a_card_has_no_class() {
        let dir = tempfile::tempdir().unwrap();
        node(dir.path(), 0, 0, 0, 0);
        node(dir.path(), 1, 0x1002, 0x744c, 110_000);
        assert!(classes_in(dir.path()).is_empty());
        assert!(classes_in(&dir.path().join("absent")).is_empty());
    }
}
