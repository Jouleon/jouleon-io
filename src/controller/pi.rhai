// Digital PI controller of the output voltage.
// In a converter with an LC filter it has to be slow (small ki), or it excites the resonance;
// the PID template damps it.
//
// control() runs once per sample (default: once per PWM period).
//   m     measured values: m.v_out in V, m.i_l in A, m.t in s
//   p     parameters from the table, and p.t_s, the sampling period in s
//   this  the controller's memory from sample to sample
// It returns the duty cycle (0 to 1). Every other number in the result can be plotted.

fn init(p) {
    #{ integral: 0.0 }
}

fn control(m, p) {
    let e = p.v_ref - m.v_out;

    // Integral part, limited to the range of the duty cycle (anti-windup).
    this.integral = clamp(this.integral + p.ki * p.t_s * e, 0.0, p.d_max);

    #{
        duty: clamp(this.integral + p.kp * e, 0.0, p.d_max),
        error: e
    }
}
