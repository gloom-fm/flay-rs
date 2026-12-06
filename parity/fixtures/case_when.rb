def fixture
  case a
  when 1 then b
  when 2, 3 then c
  else d
  end
end

case a
when 1 then b
when 2, 3 then c
else d
end
