// PI controller of the output voltage that sets the switching frequency, e.g. of an LLC converter
// above its resonance: a lower frequency gives more voltage.
//
// control() runs once per sample.
//   m     measured values: m.v_out in V, m.t in s
//   p     parameters from the table, and p.t_s, the sampling period in s
//   this  the controller's memory from sample to sample
// It returns the switching frequency in Hz. The run starts at the highest one (soft start).

fn init(p) {
    #{ integral: p.f_max }
}

fn control(m, p) {
    let e = p.v_ref - m.v_out;

    // Integral part, limited to the range of the frequency (anti-windup).
    this.integral = clamp(this.integral - p.ki * p.t_s * e, p.f_min, p.f_max);

    #{
        f_sw: clamp(this.integral - p.kp * e, p.f_min, p.f_max),
        error: e
    }
}
