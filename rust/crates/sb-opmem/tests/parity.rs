use sb_opmem::*;use chrono::{TimeZone,Utc};
fn entry(id:&str,scope:&str,repo:&str,day:u32,body:&str)->Entry{Entry{id:id.into(),scope:scope.into(),repo:repo.into(),updated:Utc.with_ymd_and_hms(2026,1,day.max(1),0,0,0).unwrap()-if day==0{chrono::Duration::days(1)}else{chrono::Duration::zero()},body:body.into(),..Default::default()}}
#[test]fn repo_key(){for(o,h,p,w)in [("git@github.com:Magrathea/Earth.git","","/src/earth","github.com/Magrathea/Earth"),("https://GitHub.com/Magrathea/Earth","box","/home/ford/earth","github.com/Magrathea/Earth"),("ssh://git@github.com/Magrathea/Earth.git","","","github.com/Magrathea/Earth"),("","","/src/earth","local:/src/earth"),("","box","/home/ford/earth","box:/home/ford/earth"),("","","","")]{assert_eq!(sb_opmem::repo_key(o,h,p),w)}}
#[test]fn memory_budget(){let e=[entry("old",GENERAL,"",1,&"a".repeat(40)),entry("new",GENERAL,"",5,&"b".repeat(40)),entry("mine",REPO,"r",2,&"c".repeat(40)),entry("other",REPO,"x",9,"d"),entry("small",GENERAL,"",0,"e")];assert_eq!(for_prompt(&e,"r",90).iter().map(|e|e.id.as_str()).collect::<Vec<_>>(),["mine","new","small"])}
#[test]fn memory_entry(){let d=tempfile::tempdir().unwrap();let s=open(d.path());let e=s.put(Entry{repo:"github.com/magrathea/earth".into(),session:"s1".into(),body:"  run make check first  ".into(),..Default::default()}).unwrap();s.recalled(&[e.id.clone()]).unwrap();let g=s.get(&e.id).unwrap();assert_eq!((g.scope.as_str(),g.repo.as_str(),g.session.as_str(),g.recalls,g.body.as_str()),(REPO,"github.com/magrathea/earth","s1",1,"run make check first"));assert!(s.get("../x").is_err())}
#[test]fn run_log(){let d=tempfile::tempdir().unwrap();let s=open(d.path());for id in ["a","b","a"]{s.add_run(Run{session:id.into(),title:id.into(),..Default::default()}).unwrap()}s.update_run("a",|r|{r.outcome="done".into();r.cost=Some(1.5)}).unwrap();let r=s.runs().unwrap();assert_eq!(r.len(),3);assert!(r[0].outcome.is_empty());assert_eq!(r[2].outcome,"done");assert_eq!(r[2].cost,Some(1.5))}
#[test]fn memory_search(){let e=[entry("a",GENERAL,"",1,"The user wants tests run one at a time"),entry("b",REPO,"github.com/magrathea/earth",2,"Run go test with -race"),entry("c",GENERAL,"",3,"Prefers short commit messages"),entry("d",REPO,"github.com/magrathea/krikkit",4,"Tests need a database")];for(q,l,w)in [("tests run",0,"a,d,b"),("TEST, earth!",0,"b,d,a"),("magrathea",1,"d"),("nothing",0,""),("",0,"d,c,b,a")]{assert_eq!(search(&e,q,l).iter().map(|e|e.id.as_str()).collect::<Vec<_>>().join(","),w)}}

#[test]
fn store_crud_and_run_line() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path());
    let before = changes();
    let e1 = s
        .put(Entry {
            body: "prefer concise commits".into(),
            ..Default::default()
        })
        .unwrap();
    assert!(changes() > before);
    let created = s.get(&e1.id).unwrap().created;
    let e2 = s
        .put(Entry {
            id: e1.id.clone(),
            body: "prefer concise atomic commits".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(e2.created, created);
    assert_eq!(s.entries().unwrap().len(), 1);
    assert_eq!(s.size().unwrap(), "prefer concise atomic commits".len());
    assert!(s
        .get("missing-entry")
        .unwrap_err()
        .to_string()
        .contains("no memory entry"));
    s.delete(&e1.id).unwrap();
    assert!(s
        .delete(&e1.id)
        .unwrap_err()
        .to_string()
        .contains("no memory entry"));
    assert_eq!(s.entries().unwrap().len(), 0);

    let r = Run {
        date: Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap(),
        session: "s1".into(),
        title: "Build".into(),
        repo: "earth".into(),
        goal: "ship".into(),
        host: "box".into(),
        outcome: "merged".into(),
        cost: Some(2.5),
    };
    let line = r.line();
    assert!(line.contains("Build in earth, goal ship, on box: merged, $2.50"));
    s.remove_all().unwrap();
    assert!(!d.path().exists());
}
