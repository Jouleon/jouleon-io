//! Import of a PLECS thermal description. `tests/data/plecs_example.xml` is an own example with
//! round numbers; every expected value is worked out by hand from the tables of that file.

use jouleon_io::plecs::{PlecsConditions, PlecsModel, PlecsRecordInput, MAX_PLECS_BYTES};
use jouleon_library::Source;

const XML: &str = include_str!("data/plecs_example.xml");

fn model() -> PlecsModel {
    PlecsModel::parse(XML).unwrap()
}

fn at(i: f64, v: f64, t_j: f64, variables: &[(&str, f64)]) -> PlecsConditions {
    let mut c = PlecsConditions::new(i, v, t_j);
    c.variables = variables.iter().map(|&(n, x)| (n.into(), x)).collect();
    c
}

fn input() -> PlecsRecordInput {
    PlecsRecordInput::new("my-mosfet", "tester")
}

#[track_caller]
fn close(got: f64, want: f64) {
    assert!((got / want - 1.0).abs() < 1e-9, "got {got}, want {want}");
}

#[track_caller]
fn error(r: Result<impl std::fmt::Debug, jouleon_core::Error>, text: &str) {
    let e = r.unwrap_err().to_string();
    assert!(e.contains(text), "\"{e}\" does not contain \"{text}\"");
}

#[test]
fn reads_names_variables_and_limits() {
    let m = model();
    assert_eq!(m.part_number, "example-sic-mosfet");
    assert_eq!(m.manufacturer, "Jouleon");
    assert!(m.is_mosfet());
    assert_eq!((m.v_max, m.t_j_max), (Some(1200.0), Some(175.0)));
    let names: Vec<_> = m.variables.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["Rgon", "Vgson", "Vgsoff"]);
    // Without a default in the file: the lower limit.
    assert_eq!(m.variables[2].default, -5.0);
    assert_eq!(m.comment, ["Example comment"]);
    let c = m.default_conditions();
    assert_eq!((c.i, c.v, c.t_j), (50.0, 800.0, 25.0));
    assert_eq!(c.variables["Rgon"], 4.0);
}

#[test]
fn values_on_the_grid() {
    let v = model().values(&at(50.0, 800.0, 25.0, &[])).unwrap();
    close(v.e_on.unwrap(), 0.2e-3);
    close(v.e_off.unwrap(), 0.08e-3);
    // V_GS = 18 V: 2.5 V + 3/5·(2 V − 2.5 V) = 2.2 V at 50 A.
    close(v.r_on.unwrap(), 0.044);
    close(v.v_diode.unwrap(), 4.0);
}

#[test]
fn values_between_the_grid_points_follow_tables_and_formulas() {
    let v = model()
        .values(&at(75.0, 600.0, 100.0, &[("Rgon", 10.0), ("Vgsoff", -2.5)]))
        .unwrap();
    // Table: 75 A gives 0.2 mJ at 400 V and 0.4 mJ at 800 V, so 0.3 mJ at 600 V.
    // R_G: 1.8/1.2 (4 Ω lies 1/4 of the way from 2 Ω to 10 Ω). Temperature: 1.075.
    close(v.e_on.unwrap(), 0.3e-3 * 1.5 * 1.075);
    // 25 °C: (0.07 + 0.14)/2 mJ; 175 °C: (0.125 + 0.25)/2 mJ; 100 °C is the middle.
    close(v.e_off.unwrap(), 0.5 * (0.105e-3 + 0.1875e-3));
    // 18 V at 75 A: 3.75 − 3/5·0.75 = 3.3 V.
    close(v.r_on_25.unwrap(), 3.3 / 75.0);
    close(v.r_on.unwrap(), 3.3 / 75.0 * 1.3);
    // −5 V: (4.5 + 5.25)/2; 0 V: (3.5 + 4.25)/2; the middle of both.
    close(v.v_diode.unwrap(), 0.5 * (4.875 + 3.875));
}

#[test]
fn no_value_outside_the_data_of_the_file() {
    let m = model();
    error(m.values(&at(101.0, 800.0, 25.0, &[])), "i = 101 is outside");
    error(m.values(&at(50.0, 300.0, 25.0, &[])), "v = 300 is outside");
    error(m.values(&at(50.0, 800.0, 200.0, &[])), "T = 200 is outside");
    let r_g = |r| at(50.0, 800.0, 25.0, &[("Rgon", r)]);
    error(m.values(&r_g(1.0)), "Rgon = 1 is outside");
    error(m.values(&r_g(f64::NAN)), "Rgon");
    error(
        m.values(&at(50.0, 800.0, 25.0, &[("Rg", 4.0)])),
        "no variable \"Rg\"",
    );
    for (i, v, t) in [
        (0.0, 800.0, 25.0),
        (50.0, f64::INFINITY, 25.0),
        (50.0, 800.0, f64::NAN),
    ] {
        assert!(m.values(&at(i, v, t, &[])).is_err());
    }
}

#[test]
fn energy_tables_have_the_grid_of_the_file() {
    let m = model();
    let (on, off) = m
        .energy_tables(&[("Rgon".to_owned(), 10.0)].into(), &[25.0, 125.0])
        .unwrap();
    close(
        on.energy(50.0, 400.0, 125.0).unwrap().value,
        0.1e-3 * 1.5 * 1.1,
    );
    close(on.energy(100.0, 800.0, 25.0).unwrap().value, 0.6e-3 * 1.5);
    close(off.energy(100.0, 400.0, 25.0).unwrap().value, 0.1e-3);
}

#[test]
fn record_has_the_values_of_the_operating_point() {
    let m = model();
    let s = m
        .mosfet_record(&at(50.0, 800.0, 125.0, &[("Rgon", 10.0)]), &input())
        .unwrap();
    s.validate().unwrap();
    assert_eq!(s.v_ds_max, 1200.0);
    assert_eq!(s.t_j_max, Some(175.0));
    let e = &s.electrical;
    assert_eq!((e.i_ref, e.v_ref), (50.0, 800.0));
    // Straight lines through 25 °C and the operating point: E_on·(1 + 0.001·(T − 25 °C)); E_off
    // 0.08 mJ at 25 °C.
    close(e.e_on_ref, 0.2e-3 * 1.5);
    close(e.e_on_tc, 0.001);
    assert!(e.freewheel.is_empty());
    close(e.e_off_ref, 0.08e-3);
    let v = m
        .values(&at(50.0, 800.0, 125.0, &[("Rgon", 10.0)]))
        .unwrap();
    let (e_on, e_off) = e.switching_energies(125.0).unwrap();
    close(e_on, 0.2e-3 * 1.5 * 1.1);
    close(e_off, v.e_off.unwrap());
    close(e.r_ds_on_25, 0.044);
    close(e.r_ds_on_tc, 0.004);
    let r: f64 = s.z_th_jc.elements.iter().map(|e| e.r).sum();
    close(r, 0.5);
    // Elmore delay of the Cauer chain at the junction: Σ R·τ of the Foster form =
    // C1·(R1 + R2)² + C2·R2² (first moment of Z_th).
    let first: f64 = s.z_th_jc.elements.iter().map(|e| e.r * e.tau).sum();
    close(first, 0.01 * 0.5 * 0.5 + 0.1 * 0.4 * 0.4);
    let Source::Datasheet(d) = &s.source else {
        panic!("{:?}", s.source)
    };
    assert_eq!(d.title, "PLECS thermal model example-sic-mosfet");
    assert!(!d.page.contains("user input"));
    let mut stated = input();
    stated.freewheel.e_on_diode = Some(jouleon_core::losses::FreewheelKind::WithRecovery);
    let s = m
        .mosfet_record(&at(50.0, 800.0, 125.0, &[("Rgon", 10.0)]), &stated)
        .unwrap();
    assert!(matches!(&s.source, Source::Datasheet(d)
        if d.page.ends_with("user input: freewheeling diode of E_on")));
    assert!(d.page.contains("50 A, 800 V, 125 °C") && d.page.contains("Rgon = 10"));
    // At 25 °C the slope comes from the highest temperature of the file.
    let s = m
        .mosfet_record(&at(50.0, 800.0, 25.0, &[]), &input())
        .unwrap();
    close(s.electrical.r_ds_on_tc, 0.004);
}

#[test]
fn record_states_the_default_variables_too() {
    let s = model()
        .mosfet_record(&at(50.0, 800.0, 25.0, &[]), &input())
        .unwrap();
    let Source::Datasheet(d) = &s.source else {
        panic!("{:?}", s.source)
    };
    assert!(
        d.page.contains("Rgon = 4") && d.page.contains("Vgsoff = -5"),
        "{}",
        d.page
    );
}

#[test]
fn record_errors_name_the_missing_part() {
    let c = at(50.0, 800.0, 25.0, &[]);
    let record = |xml: &str| PlecsModel::parse(xml).unwrap().mosfet_record(&c, &input());
    error(
        record(&XML.replace("type=\"MOSFET with Diode\"", "type=\"IGBT\"")),
        "not a MOSFET",
    );
    error(
        record(&XML.replace("TurnOffLoss", "Other")),
        "turn-off loss",
    );
    error(
        record(&XML.replace("ThermalChain", "Other")),
        "thermal chain",
    );
    error(
        record(&XML.replace("<MaxValue>1200</MaxValue>", "")),
        "voltage rating",
    );
    let no_reviewer = PlecsRecordInput::new("my-mosfet", " ");
    assert!(model().mosfet_record(&c, &no_reviewer).is_err());
}

#[test]
fn foster_chain_with_time_constants() {
    let xml = XML
        .replace("type=\"Cauer\"", "type=\"Foster\"")
        .replace("R=\"0.1\" C=\"0.01\"", "R=\"0.1\" Tau=\"0.02\"");
    let z = PlecsModel::parse(&xml).unwrap().z_th_jc.unwrap();
    close(z.elements[0].tau, 0.02);
    close(z.elements[1].tau, 0.04);
}

/// E_on at 50 A, 800 V, 25 °C (table value 0.2 mJ) with another formula.
fn formula(f: &str) -> Result<f64, jouleon_core::Error> {
    let start = XML.find("<Formula>").unwrap() + 9;
    let end = XML.find("</Formula>").unwrap();
    let xml = format!("{}{f}{}", &XML[..start], &XML[end..]);
    PlecsModel::parse(&xml)?
        .values(&at(50.0, 800.0, 25.0, &[]))
        .map(|v| v.e_on.unwrap())
}

#[test]
fn formula_arithmetic() {
    for (f, want) in [
        ("1 + 2*3 - 4/2", 5.0),
        ("(1 + 2)*3", 9.0),
        ("10 - 3 - 2", 5.0),
        ("20 - 2^2", 16.0),
        ("5 + -2^2", 1.0),
        ("2*3^2", 18.0),
        ("4^-0.5", 0.5),
        ("1.5e+1 + 2E-1", 15.2),
        ("i*v/Rref", 10_000.0),
        ("sqrt(16) + abs(-2) + min(1, 2) + max(1, 2)", 9.0),
        ("exp(0) + log(exp(3)) + log10(100) + pow(2, 3)", 14.0),
        ("E * 1000", 0.2),
        ("lookup('EonVsRg(Vds=800)', 6) * T", 35.0),
    ] {
        close(formula(f).unwrap_or_else(|e| panic!("{f}: {e}")), want);
    }
}

#[test]
fn formula_errors() {
    for (f, text) in [
        ("1 +", "value is missing"),
        ("(1", "')' expected"),
        ("1 2", "unexpected text"),
        ("foo", "unknown name \"foo\""),
        ("foo(1)", "unknown function"),
        ("lookup('none', 1)", "no table \"none\""),
        ("lookup(EonVsRg, 1)", "name of a table"),
        ("lookup('EonVsRg(Vds=800)', 1, 2)", "has 1 axes"),
        ("lookup('EonVsRg(Vds=800)", "expected"),
        ("1/0", "no finite value"),
        ("0-1", "negative energy"),
        ("ü", "unknown name"),
        ("ü§", "unexpected text"),
        ("", "formula is missing"),
        ("1.2.3", "not a number"),
    ] {
        error(formula(f), text);
    }
    error(formula(&"(".repeat(1_000)), "nested too deeply");
    error(formula(&"(".repeat(100_000)), "longer than");
    error(formula(&"abs(".repeat(1_000)), "nested too deeply");
    assert!(formula(&format!("{}1", "-".repeat(2_000))).is_ok());
    // Long, not deep.
    close(
        formula(&format!("1{}", "+1".repeat(1_500))).unwrap(),
        1_501.0,
    );
}

#[test]
fn bad_files_are_errors() {
    error(PlecsModel::parse(""), "not readable as XML");
    error(PlecsModel::parse("<a/>"), "not a thermal description");
    error(PlecsModel::parse("<SemiconductorLibrary/>"), "Package");
    error(
        PlecsModel::parse(&" ".repeat(MAX_PLECS_BYTES + 1)),
        "larger than",
    );
    for (from, to, text) in [
        ("0 0.2 0.6", "0 0.2", "values for a grid"),
        ("0 0.2 0.6", "0 x 0.6", "\"x\" is not a number"),
        ("0 0.2 0.6", "0 NaN 0.6", "not a number"),
        (
            "<CurrentAxis>0 50 100",
            "<CurrentAxis>0 50 40",
            "increasing",
        ),
        ("Table only", "Magic", "unknown computation method"),
        ("Table3D", "Table4D", "unknown table type"),
        ("R=\"0.1\"", "R=\"-0.1\"", ""),
        ("C=\"0.01\"", "", "without C"),
    ] {
        error(PlecsModel::parse(&XML.replace(from, to)), text);
    }
}

#[test]
fn truncated_and_damaged_files_never_panic() {
    for (k, _) in XML.char_indices().step_by(7) {
        assert!(PlecsModel::parse(&XML[..k]).is_err());
        let damaged = format!("{}{}", &XML[..k], XML[k..].get(5..).unwrap_or(""));
        if let Ok(m) = PlecsModel::parse(&damaged) {
            let c = m.default_conditions();
            let _ = (m.values(&c), m.mosfet_record(&c, &input()));
        }
    }
}

/// Rounded axes of real files have equal neighbours: the table steps there.
#[test]
fn equal_neighbours_on_an_axis_are_a_step() {
    let e_on = |axis: &str, i: f64| {
        let xml = XML.replacen("<CurrentAxis>0 50 100", &format!("<CurrentAxis>{axis}"), 1);
        let m = PlecsModel::parse(&xml).unwrap();
        m.values(&at(i, 800.0, 25.0, &[])).unwrap().e_on.unwrap()
    };
    close(e_on("0 50 50", 25.0), 0.1e-3);
    close(e_on("0 50 50", 50.0), 0.6e-3);
    close(e_on("0 0 50", 25.0), 0.4e-3);
}

/// Conduction data for a part of the currents and temperatures only.
#[test]
fn defaults_stay_inside_the_data() {
    let xml = XML
        .replace("<XAxis>0 50 100</XAxis>", "<XAxis>0 5 20</XAxis>")
        .replace("<CurrentAxis>0 50 100", "<CurrentAxis>0 10 100")
        .replace("(1+0.004*(T-25))", "(1+0.004*(T-25)+0*lookup('t',T))")
        .replacen(
            "<Table1D>",
            "<Table1D><Name>t</Name><XAxis>25 160</XAxis>\
             <FunctionValues>0 0</FunctionValues></Table1D><Table1D>",
            1,
        );
    let m = PlecsModel::parse(&xml).unwrap();
    let c = m.default_conditions();
    assert_eq!(c.i, 10.0);
    let s = m.mosfet_record(&c, &input()).unwrap();
    close(s.electrical.r_ds_on_tc, 0.004);
    let Source::Datasheet(d) = &s.source else {
        panic!("{:?}", s.source)
    };
    assert!(d.page.contains("from 25 °C and 150 °C"), "{}", d.page);
}

/// Sizes that would take minutes, or wrap the number of points on a 32-bit target.
#[test]
fn sizes_are_limited() {
    let zeros = "0 ".repeat(65_536);
    let big = format!(
        "<CustomTables><Table2D><Name>big</Name><XAxis>{zeros}</XAxis><YAxis>{zeros}</YAxis>\
         <FunctionValues/></Table2D>"
    );
    error(
        PlecsModel::parse(&XML.replace("<CustomTables>", &big)),
        "big: more than",
    );
    let chain = "<RCElement R=\"0.1\" C=\"0.01\"/>";
    for (n, ok) in [(50, true), (51, false)] {
        let xml = XML.replace(chain, &chain.repeat(n - 1));
        assert_eq!(PlecsModel::parse(&xml).is_ok(), ok, "{n}");
    }
    let constant = "<Constant><Name>a</Name><Value>1</Value></Constant>";
    error(
        PlecsModel::parse(&XML.replace(
            "<Constants>",
            &format!("<Constants>{}", constant.repeat(500)),
        )),
        "more than 500 constants",
    );
}

/// The chain as the branch of a thermal model, next to an empty element at the other place.
#[test]
fn thermal_model_with_a_branch() {
    let start = XML.find("<ThermalChain").unwrap();
    let end = XML.find("</ThermalChain>").unwrap();
    let branch = XML[start..end].replace("ThermalChain", "Branch");
    let xml = format!(
        "{}<ThermalChain type=\"Cauer\">{}",
        &XML[..start],
        &XML[end..]
    )
    .replace(
        "<Comment>",
        &format!("<ThermalModel>{branch}</Branch></ThermalModel><Comment>"),
    );
    let m = PlecsModel::parse(&xml).unwrap();
    assert_eq!(m.z_th_jc, model().z_th_jc);
    let lower = xml.replace("type=\"Cauer\"", "type=\"cauer\"");
    assert_eq!(PlecsModel::parse(&lower).unwrap().z_th_jc, m.z_th_jc);
    error(
        PlecsModel::parse(&xml.replace("type=\"Cauer\"", "type=\"Pi\"")),
        "unknown type",
    );
}

#[test]
fn empty_thermal_chain_is_no_thermal_chain() {
    let xml = XML.replace("<RCElement", "<Other");
    let m = PlecsModel::parse(&xml).unwrap();
    assert!(m.z_th_jc.is_none());
    let c = at(50.0, 800.0, 25.0, &[]);
    error(m.mosfet_record(&c, &input()), "no thermal chain");
}

#[test]
fn text_behind_a_comment_counts() {
    close(formula("2<!-- x -->*3").unwrap(), 6.0);
}

/// Description of a diode: conduction table without a gate, dummy energy table.
#[test]
fn diode_has_valid_defaults() {
    let xml = r#"<SemiconductorLibrary><Package vendor="Jouleon" partnumber="example-diode">
        <SemiconductorData type="Diode">
          <TurnOnLoss><ComputationMethod>Table only</ComputationMethod>
            <CurrentAxis>0</CurrentAxis><VoltageAxis>0</VoltageAxis>
            <TemperatureAxis>0</TemperatureAxis>
            <Energy scale="1"><Temperature><Voltage>0</Voltage></Temperature></Energy>
          </TurnOnLoss>
          <ConductionLoss><ComputationMethod>Table only</ComputationMethod>
            <CurrentAxis>0 5 10</CurrentAxis><TemperatureAxis>25 175</TemperatureAxis>
            <VoltageDrop scale="1"><Temperature>0.9 1.2 1.5</Temperature>
              <Temperature>0.7 1.3 1.9</Temperature></VoltageDrop>
          </ConductionLoss>
        </SemiconductorData></Package></SemiconductorLibrary>"#;
    let m = PlecsModel::parse(xml).unwrap();
    let c = m.default_conditions();
    assert_eq!((c.i, c.v), (5.0, 1.0));
    let v = m.values(&c).unwrap();
    close(v.r_on.unwrap(), 1.2 / 5.0);
    assert_eq!(v.e_on, Some(0.0));
    error(
        m.energy_tables(&Default::default(), &[25.0]),
        "the table is empty",
    );
    error(m.mosfet_record(&c, &input()), "not a MOSFET");
}

/// Conduction table that starts at 40 °C, formula of the diode that cannot be read.
#[test]
fn missing_data_are_noted_or_named() {
    let xml = XML
        .replace("(1+0.004*(T-25))", "(1+0*lookup('t',T))")
        .replace("i,T,Vgsoff)", "i,T > 25)")
        .replacen(
            "<Table1D>",
            "<Table1D><Name>t</Name><XAxis>40 150</XAxis>\
             <FunctionValues>0 0</FunctionValues></Table1D><Table1D>",
            1,
        );
    let m = PlecsModel::parse(&xml).unwrap();
    let c = at(50.0, 800.0, 125.0, &[]);
    let v = m.values(&c).unwrap();
    close(v.v_on.unwrap(), 2.2);
    close(v.r_on.unwrap(), 0.044);
    assert_eq!((v.r_on_25, v.v_diode), (None, None));
    assert_eq!(v.notes.len(), 2, "{:?}", v.notes);
    assert!(v.notes[0].contains("= 25 is outside") && v.notes[1].contains("')' expected"));
    error(m.mosfet_record(&c, &input()), "= 25 is outside");
}

#[test]
fn record_states_the_temperature_dependence() {
    let record = |f: &str, t_j: f64| {
        PlecsModel::parse(&XML.replace("(1+0.004*(T-25))", f))
            .unwrap()
            .mosfet_record(&at(50.0, 800.0, t_j, &[]), &input())
    };
    let s = record("1", 125.0).unwrap();
    assert_eq!(s.electrical.r_ds_on_tc, 0.0);
    let Source::Datasheet(d) = &s.source else {
        panic!("{:?}", s.source)
    };
    assert!(d.page.contains("without temperature dependence"));
    // Falls below 0 V above 125 °C.
    error(record("(1-0.01*(T-25))", 150.0), "must be > 0");
    error(record("v", 25.0), "unknown name \"v\"");
}

/// Off the middle of the outer axes, so that a swap of two axes cannot hide.
#[test]
fn order_of_the_axes() {
    // 100 A, 1/4 of the way from 400 V to 800 V, 1/10 of the way from 25 °C to 175 °C:
    // 25 °C: 0.125 mJ; 175 °C: 0.25 mJ.
    let v = model()
        .values(&at(100.0, 500.0, 40.0, &[("Vgsoff", -4.0)]))
        .unwrap();
    close(v.e_off.unwrap(), 0.9 * 0.125e-3 + 0.1 * 0.25e-3);
    // 100 A: −5 V: 5.1 V, 0 V: 4.1 V; 1/5 of the way.
    close(v.v_diode.unwrap(), 4.9);
    // −5 V at 175 °C and 0 V at 25 °C differ: 6 V and 4 V.
    let corner = |t_j, v_gs| {
        let v = model().values(&at(100.0, 800.0, t_j, &[("Vgsoff", v_gs)]));
        v.unwrap().v_diode.unwrap()
    };
    close(corner(175.0, -5.0), 6.0);
    close(corner(25.0, 0.0), 4.0);
}
