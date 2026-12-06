def fixture
  begin; a; rescue => @e; end; begin; b; rescue => self.c; end; begin; d; rescue => E; end
end

begin; a; rescue => @e; end; begin; b; rescue => self.c; end; begin; d; rescue => E; end
