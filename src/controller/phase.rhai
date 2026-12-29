// PI controller of the output voltage that sets the phase shift between two bridges, e.g. of a dual
// active bridge: a larger shift transfers more power.
//
// control() runs once per sample.
//   m     measured values: m.v_out in V, m.t in s
//   p     parameters from the table, and p.t_s, the sampling period in s
//   this  the controller's memory from sample to sample
// It returns the phase shift in periods (0.25 is 90 degrees), added to the phase drawn at the switches.

fn init(p) {
    #{ integral: 0.0 }
}

fn control(m, p) {
    let e = p.v_ref - m.v_out;

    // Integral part, limited to the range of the phase shift (anti-windup).
    this.integral = clamp(this.integral + p.ki * p.t_s * e, p.ph_min, p.ph_max);

    #{
        shift: clamp(this.integral + p.kp * e, p.ph_min, p.ph_max),
        error: e
    }
}
