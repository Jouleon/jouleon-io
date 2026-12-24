// Digital PID controller of the output voltage with a filtered derivative.
//
// control() runs once per sample (default: once per PWM period).
//   m     measured values: m.v_out in V, m.i_l in A, m.t in s
//   p     parameters from the table, and p.t_s, the sampling period in s
//   this  the controller's memory from sample to sample
// It returns the duty cycle (0 to 1). Every other number in the result can be plotted.

fn init(p) {
    #{ integral: 0.0, slope: 0.0, v_last: (), }
}

fn control(m, p) {
    let e = p.v_ref - m.v_out;

    // Derivative of the measured voltage (not of the error, so a new set point gives no kick),
    // through a first-order low pass with the time constant t_f.
    if this.v_last == () {
        this.v_last = m.v_out;
    }
    let slope = (m.v_out - this.v_last) / p.t_s;
    this.slope += (slope - this.slope) * p.t_s / (p.t_f + p.t_s);
    this.v_last = m.v_out;

    // Integral part, limited to the range of the duty cycle (anti-windup).
    this.integral = clamp(this.integral + p.ki * p.t_s * e, 0.0, p.d_max);

    #{
        duty: clamp(this.integral + p.kp * e - p.kd * this.slope, 0.0, p.d_max),
        error: e
    }
}
