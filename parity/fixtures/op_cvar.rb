def fixture
  @@a += 1; @@b ||= 2; @@c &&= d
end

@@a += 1; @@b ||= 2; @@c &&= d
