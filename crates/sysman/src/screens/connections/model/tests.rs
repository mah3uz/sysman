use schema::connections::Table;

use super::*;

fn end(addr: &str, port: u16) -> Endpoint {
    Endpoint {
        addr: addr.parse().unwrap(),
        port,
    }
}

pub fn connection(cookie: u64, comm: Option<&str>, remote: &str, port: u16) -> Connection {
    Connection {
        proto: Proto::Tcp,
        state: "established".into(),
        direction: Direction::Out,
        local: end("192.0.2.10", 40000 + cookie as u16 % 20000),
        remote: end(remote, port),
        uid: 1000,
        user: Some("alex".into()),
        unit: None,
        pid: comm.map(|_| 50),
        start_ticks: comm.map(|_| 5),
        comm: comm.map(str::to_owned),
        cookie,
        rx_bytes: Some(1000),
        tx_bytes: Some(100),
        rtt_us: Some(2000),
        retransmits: Some(0),
        since: 100,
    }
}

pub fn reading(t: f64, connections: Vec<Connection>) -> Reading {
    Reading {
        table: Table {
            t,
            total: connections.len() as u64,
            connections,
            ..Table::default()
        },
        began: 100,
        ..Reading::default()
    }
}

fn model(connections: Vec<Connection>) -> Model {
    let mut model = Model::default();
    model.read(&reading(100., connections));
    model
}

fn shown(m: &Model) -> Vec<(u16, String, usize)> {
    let name = |l: &Line| match l.key {
        Key::App(_) => m.rows[l.rows[0]].name.to_string(),
        Key::Remote(_, addr) => addr.to_string(),
        Key::Connection(id) => endpoint(id.1),
    };
    m.lines.iter().map(|l| (l.depth, name(l), l.rows.len())).collect()
}

#[test]
fn a_program_shows_what_it_moves_in_all_and_with_whom() {
    let mut fox = [
        connection(1, Some("fox"), "192.0.2.1", 443),
        connection(2, Some("fox"), "192.0.2.1", 443),
        connection(3, Some("fox"), "198.51.100.7", 80),
    ];
    fox[2].rx_bytes = Some(50);
    let mut m = model([&fox[..], &[connection(4, Some("ssh"), "192.0.2.9", 22)]].concat());
    let row = |d, n: &str, c| (d, n.to_owned(), c);
    assert_eq!(
        shown(&m),
        [
            row(0, "fox", 3),
            row(1, "192.0.2.1", 2),
            row(1, "198.51.100.7:80", 1),
            row(0, "ssh", 1)
        ],
        "one connection is its own row and not a group of one"
    );
    let sum = &m.lines[0].sum;
    assert_eq!((sum.received, sum.sent, sum.remotes), (Some(2050), Some(300), 2));
    m.toggle(m.lines[1].key);
    assert_eq!(m.lines.len(), 6, "the address opens to its two connections");
    m.toggle(m.lines[0].key);
    assert_eq!(shown(&m), [row(0, "fox", 3), row(0, "ssh", 1)]);
}

#[test]
fn a_program_with_one_address_is_not_nested_twice() {
    let m = model(vec![
        connection(1, Some("fox"), "192.0.2.1", 443),
        connection(2, Some("fox"), "192.0.2.1", 443),
    ]);
    assert_eq!(m.lines.iter().map(|l| l.depth).collect::<Vec<_>>(), [0, 1, 1]);
}

#[test]
fn a_rate_needs_two_readings_and_udp_never_reads_as_idle() {
    let mut udp = connection(2, Some("fox"), "192.0.2.1", 443);
    (udp.proto, udp.rx_bytes, udp.tx_bytes) = (Proto::Udp, None, None);
    let mut tcp = connection(1, Some("fox"), "192.0.2.1", 443);
    let mut m = model(vec![tcp.clone(), udp.clone()]);
    assert_eq!(m.lines[0].sum.down, None, "one reading says nothing about speed");
    tcp.rx_bytes = Some(5000);
    m.read(&reading(102., vec![tcp, udp]));
    let sum = &m.lines[0].sum;
    assert_eq!((sum.down, sum.up), (Some(2000.), Some(0.)));
    assert_eq!(sum.uncounted, 1, "the sum says that a part of it was not counted");
    let one = m.rows.iter().find(|r| r.c.proto == Proto::Udp).unwrap();
    assert_eq!((one.down, one.total()), (None, None), "not a zero");
}

#[test]
fn a_program_that_cannot_be_named_shows_its_service_and_never_someone_elses_name() {
    let mut service = connection(1, None, "192.0.2.1", 443);
    service.unit = Some("tail\\x2dscale.service".into());
    let mut nobody = connection(2, None, "192.0.2.1", 443);
    nobody.uid = 0;
    let m = model(vec![
        service,
        nobody,
        connection(3, Some("tail-scale"), "192.0.2.1", 443),
    ]);
    let mut names: Vec<_> = m.rows.iter().map(|r| (r.name.to_string(), r.named)).collect();
    names.sort_by_key(|(_, n)| *n as u8);
    assert_eq!(
        names,
        [
            ("tail-scale".into(), Named::Process),
            ("tail-scale".into(), Named::Unit),
            ("Unknown program".into(), Named::Nobody)
        ]
    );
    assert_eq!(m.lines.len(), 3, "a service is not mixed with a program of its name");
    assert_eq!(m.counts.unnamed, 2);
}

#[test]
fn a_connection_that_winds_down_keeps_the_program_it_belonged_to() {
    let mut c = connection(1, Some("fox"), "192.0.2.1", 443);
    let mut m = model(vec![c.clone()]);
    (c.pid, c.start_ticks, c.comm, c.user, c.uid) = (None, None, None, None, 0);
    c.state = "fin-wait-2".into();
    m.read(&reading(102., vec![c]));
    let row = &m.rows[0];
    assert_eq!((&*row.name, row.c.uid, row.phase), ("fox", 1000, Phase::Closing));
}

#[test]
fn new_ones_stand_out_and_closed_ones_stay_for_one_reading_without_being_counted() {
    let (a, b) = (
        connection(1, Some("a"), "192.0.2.1", 1),
        connection(2, Some("b"), "192.0.2.2", 2),
    );
    let mut m = model(vec![a.clone()]);
    assert_eq!(
        m.rows[0].age,
        Age::Steady,
        "what was there when the page opened is not news"
    );
    m.read(&reading(102., vec![b.clone()]));
    let ages: Vec<_> = m.rows.iter().map(|r| (r.c.cookie, r.age)).collect();
    assert_eq!(ages, [(2, Age::New), (1, Age::Gone)]);
    assert_eq!(m.counts.all, 1);
    m.read(&reading(104., vec![b]));
    assert_eq!(m.rows.iter().map(|r| r.age).collect::<Vec<_>>(), [Age::Steady]);
}

#[test]
fn how_long_it_is_open_is_exact_only_when_it_was_seen_to_open() {
    let old = connection(1, Some("a"), "192.0.2.1", 1);
    let mut m = model(vec![old.clone()]);
    let mut new = connection(2, Some("a"), "192.0.2.1", 1);
    new.since = 150;
    let mut again = reading(160., vec![old, new]);
    // a restarted daemon counts from its own first reading
    again.began = 150;
    again.table.connections[0].since = 150;
    m.read(&again);
    let open: Vec<_> = m.rows.iter().map(|r| open_for(r.seen, r.before, 160.)).collect();
    assert_eq!(open[0], "over 1m");
    let mut m = model(vec![]);
    let mut new = connection(2, Some("a"), "192.0.2.1", 1);
    new.since = 150;
    m.read(&reading(160., vec![new]));
    assert_eq!(open_for(m.rows[0].seen, m.rows[0].before, 160.), "10s");
}

#[test]
fn connections_within_this_machine_are_hidden_and_counted() {
    let mut own = connection(2, Some("b"), "192.0.2.10", 80);
    own.local = end("192.0.2.10", 5000);
    let rows = vec![
        connection(1, Some("a"), "127.0.0.1", 80),
        own,
        connection(3, Some("c"), "192.0.2.1", 80),
        connection(4, Some("d"), "::ffff:127.0.0.1", 80),
    ];
    let mut m = model(rows);
    assert_eq!((m.counts.all, m.counts.within, m.lines.len()), (1, 3, 1));
    m.controls.within = true;
    m.rebuild();
    assert_eq!((m.counts.all, m.lines.len()), (4, 4));
}

#[test]
fn ipv6_is_written_with_its_port_apart_and_a_mapped_address_as_the_ipv4_it_is() {
    let m = model(vec![
        connection(1, Some("a"), "2001:db8::1", 443),
        connection(2, Some("b"), "::ffff:198.51.100.7", 443),
        connection(3, Some("b"), "198.51.100.7", 443),
    ]);
    assert_eq!(endpoint(m.rows[0].c.remote), "[2001:db8::1]:443");
    let b = &m.lines[m.lines.iter().position(|l| l.rows.len() == 2).unwrap()];
    assert_eq!(b.sum.remotes, 1, "both are the same machine");
}

fn found(m: &mut Model, text: &str) -> Vec<u64> {
    m.query = Query::parse(text);
    m.grouped = false;
    m.sort = (Col::App, false);
    m.rebuild();
    m.lines.iter().map(|l| m.rows[l.rows[0]].c.cookie).collect()
}

#[test]
fn the_filter_finds_by_what_people_know_of_a_connection() {
    let mut web = connection(1, Some("Isolated Web Co"), "2001:db8::1", 443);
    web.state = "close-wait".into();
    let mut ssh = connection(2, Some("sshd"), "192.0.2.7", 50000);
    ssh.local.port = 22;
    (ssh.direction, ssh.user, ssh.unit) = (Direction::In, Some("root".into()), Some("sshd.service".into()));
    let mut m = model(vec![web, ssh]);
    for (text, expected) in [
        ("", vec![1, 2]),
        ("port:443", vec![1]),
        ("port:22", vec![2]),
        ("port:4", vec![]),
        ("app:\"isolated web\"", vec![1]),
        ("2001:db8::1", vec![1]),
        ("192.0.2.7", vec![2]),
        ("192.0.2", vec![2]),
        ("address:192.0.2", vec![2]),
        ("user:root", vec![2]),
        ("unit:sshd direction:incoming", vec![2]),
        ("state:closing", vec![1]),
        ("state:close-wait", vec![1]),
        ("user:root port:443", vec![]),
    ] {
        assert_eq!(found(&mut m, text), expected, "{text:?}");
    }
}

#[test]
fn selecting_a_folded_connection_opens_what_hides_it() {
    let mut m = model(vec![
        connection(1, Some("fox"), "192.0.2.1", 443),
        connection(2, Some("fox"), "192.0.2.1", 443),
        connection(3, Some("fox"), "192.0.2.2", 443),
    ]);
    m.toggle(m.lines[0].key);
    assert_eq!(m.lines.len(), 1);
    let id = (2, end("192.0.2.1", 443));
    let line = m.reveal(id).expect("it is listed now");
    assert_eq!(m.lines[line].key, Key::Connection(id));
}

#[test]
fn the_chart_adds_up_only_what_is_selected() {
    let mut a = connection(1, Some("a"), "192.0.2.1", 1);
    let mut b = connection(2, Some("b"), "192.0.2.2", 2);
    let mut m = model(vec![a.clone(), b.clone()]);
    (a.rx_bytes, b.rx_bytes) = (Some(3000), Some(9000));
    m.read(&reading(102., vec![a, b]));
    let key = Key::App(m.rows[0].app);
    let (down, _) = m.trail(key);
    assert_eq!(down.iter().map(|b| b.avg).collect::<Vec<_>>(), [1000.]);
}

#[test]
fn every_listed_connection_is_in_exactly_one_group_at_the_daemons_limit() {
    let many = (0..5000).map(|i| {
        let app = format!("app{}", i % 40);
        connection(i, Some(&app), &format!("198.51.{}.{}", i % 7, i % 250), 443)
    });
    let mut m = model(many.collect());
    let apps = || m.lines.iter().filter(|l| l.depth == 0);
    assert_eq!(apps().count(), 40);
    assert_eq!(apps().map(|l| l.rows.len()).sum::<usize>(), 5000);
    m.grouped = false;
    m.rebuild();
    assert_eq!(m.lines.len(), 5000);
}

fn listener(protocol: Protocol, address: &str, port: u16, holders: &[(u32, &str)]) -> Listener {
    Listener {
        protocol,
        address: address.parse().unwrap(),
        port,
        uid: 0,
        inode: 7,
        holders: holders
            .iter()
            .map(|&(pid, comm)| Holder {
                pid,
                start_time: 5,
                comm: comm.into(),
            })
            .collect(),
    }
}

fn ports(listeners: &[Listener], rows: Vec<Connection>) -> Ports {
    let mut ports = Ports::default();
    ports.read(&Reading::default(), listeners, Some("sysman-helper is not running"));
    ports.connect(&model(rows).rows);
    ports
}

#[test]
fn a_port_is_listed_once_and_reachable_as_far_as_its_widest_address() {
    let web = [(9, "nginx")];
    let p = ports(
        &[
            listener(Protocol::Tcp, "127.0.0.1", 80, &web),
            listener(Protocol::Tcp6, "::", 80, &web),
            listener(Protocol::Tcp, "127.0.0.1", 5432, &[]),
            listener(Protocol::Tcp, "192.0.2.10", 8443, &web),
            listener(Protocol::Udp, "0.0.0.0", 40000, &web),
        ],
        vec![],
    );
    let reach: Vec<_> = p.lines.iter().map(|&i| (p.all[i].port, p.all[i].reach())).collect();
    assert_eq!(
        reach,
        [
            (80, Reach::Network),
            (5432, Reach::Machine),
            (8443, Reach::Address),
            (40000, Reach::Network)
        ]
    );
    assert_eq!(
        p.listening().count(),
        3,
        "a UDP port may be a client's, so it is not counted"
    );
    let hidden = p.all.iter().find(|p| p.port == 5432).unwrap();
    assert!(hidden.note.as_ref().unwrap().contains("helper is not running"));
}

#[test]
fn a_port_says_who_is_connected_and_names_a_program_of_this_machine() {
    let mut there = connection(1, Some("psql"), "127.0.0.1", 5432);
    there.local = end("127.0.0.1", 40001);
    let mut here = connection(2, Some("postgres"), "127.0.0.1", 40001);
    (here.local, here.direction) = (end("127.0.0.1", 5432), Direction::In);
    let mut out = connection(3, Some("fox"), "192.0.2.1", 443);
    out.local.port = 5432;
    let p = ports(
        &[listener(Protocol::Tcp, "127.0.0.1", 5432, &[(9, "postgres")])],
        vec![there, here, out],
    );
    let clients = &p.all[0].clients;
    assert_eq!(clients.len(), 1);
    assert_eq!(clients[0].name.as_deref(), Some("psql"));
}

#[test]
fn a_socket_unit_waiting_for_its_first_connection_is_not_called_systemd_alone() {
    let p = ports(
        &[
            listener(Protocol::Tcp, "0.0.0.0", 22, &[(1, "systemd")]),
            listener(Protocol::Tcp, "0.0.0.0", 631, &[(1, "systemd"), (90, "cupsd")]),
        ],
        vec![],
    );
    assert!(p.all[0].note.is_some());
    assert_eq!(
        (&*p.all[1].name, &p.all[1].note),
        ("cupsd", &None),
        "the service has it"
    );
}

fn flow(app: &str, remote: Option<&str>, proto: Proto) -> Row {
    let owner = Owner::new(Some(1000), None, Some((String::new(), app.to_owned())));
    let flow = Flow {
        app: owner.app,
        dir: Direction::Out,
        proto,
        remote: remote.map(|a| a.parse().unwrap()),
        port: 443,
        count: 3,
        failed: 0,
        rx: 0,
        tx: 0,
        retransmits: 0,
        rtt_min_us: None,
        first: 100,
        last: 200,
        owners: vec![1],
    };
    Row::past(&flow, &[&owner], None)
}

#[test]
fn udp_on_record_is_not_shown_as_a_zero_and_a_sum_of_addresses_is_not_one_address() {
    let udp = flow("fox", Some("192.0.2.1"), Proto::Udp);
    assert_eq!((udp.c.rx_bytes, udp.c.tx_bytes), (None, None));
    assert_eq!(flow("fox", Some("192.0.2.1"), Proto::Tcp).c.rx_bytes, Some(0));
    let mut m = Model::default();
    m.show(vec![flow("fox", None, Proto::Tcp)], 300);
    assert_eq!(found(&mut m, "0.0.0.0").len(), 0);
    assert_eq!(found(&mut m, "app:fox").len(), 1);
}

#[test]
fn a_program_on_record_is_the_one_that_is_open_now() {
    let now = Row::new(connection(1, Some("fox"), "192.0.2.1", 443), 100);
    assert_eq!(flow("fox", Some("192.0.2.1"), Proto::Tcp).app, now.app);
}

#[test]
fn a_network_owner_is_searched_for_like_an_address() {
    let table = "8.8.8.0\t8.8.8.255\t64500\tZZ\tEXAMPLE - Example Hosting, Inc.\n";
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), table).unwrap();
    let mut m = model(vec![
        connection(1, Some("fox"), "8.8.8.8", 443),
        connection(2, Some("fox"), "9.9.9.9", 443),
    ]);
    assert_eq!(found(&mut m, "example").len(), 0);
    m.set_owners(Some(Arc::new(Owners::load(file.path()).unwrap())));
    assert_eq!(found(&mut m, "example"), [1]);
    assert_eq!(found(&mut m, "owner:\"example hosting\""), [1]);
}
