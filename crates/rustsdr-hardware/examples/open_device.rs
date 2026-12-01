use rs_rtl::{DeviceId, RtlSdr};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("================================");
    println!("       RustSDR Hardware Test");
    println!("================================");

    let mut sdr = RtlSdr::open(DeviceId::Index(0))?;

    println!("[OK] RTL-SDR opened");
    println!("Board variant : {:?}", sdr.board_variant());
    println!("Tuner type    : {:?}", sdr.tuner_type());

    // Configure receiver
    let frequency: u32 = 100_000_000;
    let sample_rate: u32 = 2_400_000;
    let gain: i32 = 297;

    // Apply settings in this order
    sdr.set_sample_rate(sample_rate)?;
    sdr.set_center_freq(frequency)?;
    sdr.set_bandwidth(0)?;

    // Set gain last
    sdr.set_gain_manual(gain)?;

    println!("[OK] Configuration applied");

    println!("\n--- Actual Hardware Settings ---");
    println!(
        "Center frequency : {:.3} MHz",
        sdr.center_freq() as f64 / 1_000_000.0
    );
    println!(
        "Sample rate      : {:.3} MS/s",
        sdr.sample_rate() as f64 / 1_000_000.0
    );

    let actual_gain = sdr.read_gain()?;
    println!("Gain             : {:.1} dB", actual_gain as f32 / 10.0);

    println!("\n--- Gain Diagnostic ---");

    println!("Supported gains: {:?}", sdr.gains());

    for requested in [0, 77, 144, 207, 297, 364, 434, 496] {
        sdr.set_gain_manual(requested)?;

        let actual = sdr.read_gain()?;

        println!(
            "Requested: {:>3.1} dB | Read: {:>3.1} dB | Raw: {}",
            requested as f32 / 10.0,
            actual as f32 / 10.0,
            actual
        );
    }

    println!("\n--- Automatic Gain Test ---");

    sdr.set_gain_auto()?;
    println!("Automatic mode: {} (raw)", sdr.read_gain()?);

    println!("\n--- Manual Gain Test ---");

    for gain in [77, 207, 297, 434] {
        sdr.set_gain_manual(gain)?;

        println!(
            "Requested: {:.1} dB | Read: {:.1} dB",
            gain as f32 / 10.0,
            sdr.read_gain()? as f32 / 10.0
        );
    }
    println!("\n[OK] Receiver configuration successful!");

    Ok(())
}
