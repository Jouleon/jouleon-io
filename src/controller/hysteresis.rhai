// Hysteresis control of the inductor current with a voltage controller around it.
// The switch turns off when the current reaches i_max and on when it falls to i_min, so the
// switching frequency follows from the band and the circuit.
//
// control() runs once per sample, and at the instant at which a comparator changes.
//   m     measured values: m.v_out in V, m.i_l in A, m.t in s, and m.event: the name of the
//         comparator that called, "" at a sample
//   p     parameters from the table, and p.t_s, the sampling period in s
//   this  the controller's memory from call to call
// It returns the state of the switch (1 on, 0 off) and the two thresholds in A.

fn init(p) {
    #{ on: 0.0, integral: 0.0, i_ref: 0.0 }
}

fn control(m, p) {
    if m.event == "" {
        // Voltage controller: mean current, limited to 0 to i_lim (anti-windup).
        let e = p.v_ref - m.v_out;
        this.integral = clamp(this.integral + p.ki * p.t_s * e, 0.0, p.i_lim);
        this.i_ref = clamp(this.integral + p.kp * e, 0.0, p.i_lim);
    }
    let i_max = this.i_ref + 0.5 * p.band;
    let i_min = this.i_ref - 0.5 * p.band;

    // The comparison covers a threshold that moved past the current at a sample.
    if m.event == "upper" || m.i_l > i_max {
        this.on = 0.0;
    } else if m.event == "lower" || m.i_l < i_min {
        this.on = 1.0;
    }

    #{ on: this.on, i_max: i_max, i_min: i_min, i_ref: this.i_ref }
}
